#![cfg(any(target_os = "linux", windows))]
use std::{
    sync::Arc,
    time::{Duration, UNIX_EPOCH},
};
use wefton_contracts::{
    platform_policy_records::OperationClock,
    platform_records::*,
    platform_recovery_records::*,
    platform_tree_records::*,
    proto_envelope::Envelope,
    proto_vocab::{MessagePriority, MessageType},
};
use wefton_feature_ports::recovery::RecoveryService;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_messages::tasks_messages::{
    recovery_journal::*, recovery_ops::settle_recovery, recovery_settlement::production_settlement,
};
use wefton_session_rules::recovery_decision::*;
use wefton_sessions::sessions::{
    recovery_identity::claim_work,
    recovery_provider::{BoundRecoveryProvider, HOLDS},
};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort, StoredRecord};
use wefton_storage::{
    st_audit_log::{AuditLogOptions, open_audit_log},
    st_store::{FileStoreOptions, open_file_store, storage_state_ports},
};

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";
const OTHER: &str = "project_0123456789abcdef0123456789abcdee";
const MESSAGE: &str = "message-1";

struct Rig {
    state: Arc<dyn StatePorts>,
    identity: WorkIdentity,
    _root: tempfile::TempDir,
    data: std::path::PathBuf,
}
fn text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}

fn sample(ms: u64) -> ClockEvidence {
    ClockEvidence::VerifiedWithBaseline {
        boot_identity: "boot".into(),
        source: "paired".into(),
        sampled_utc: UNIX_EPOCH + Duration::from_millis(ms),
        awake_ms: ms,
        suspend_inclusive_ms: ms,
    }
}
fn open(root: &std::path::Path) -> Arc<dyn StatePorts> {
    let store = open_file_store(FileStoreOptions {
        dir: root.into(),
        lock_timeout: Duration::from_secs(2),
        max_cache_bytes: 0,
    });
    let audit = open_audit_log(AuditLogOptions {
        file: root.join(wefton_foundation::AUDIT_LOG_FILE),
        lock_timeout: Duration::from_secs(2),
        max_segment_bytes: 5_000_000,
    });
    Arc::new(storage_state_ports(
        store,
        audit,
        Box::new(wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap()),
        Box::new(wefton_maintenance::ops_read_only::ReadOnlyCredentials),
    ))
}

impl Rig {
    fn new() -> Self {
        Self::at_epoch(1)
    }

    fn at_epoch(owner_epoch: u64) -> Self {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        wefton_host_state::data_root::create_data_root(&data).unwrap();
        let path = data.canonicalize().unwrap();
        wefton_host_state::data_root::create_data_root(&path.join("locks")).unwrap();
        let state = open(&path);
        for id in [PROJECT, OTHER] {
            state
                .store()
                .insert(
                    "projects",
                    &InsertRecord {
                        id: id.into(),
                        fields: [("name".into(), text("project"))].into(),
                    },
                )
                .unwrap();
        }
        let mut scope = wefton_host_state::platform_scope::platform_scope(&path).unwrap();
        scope.project_id = Some(PROJECT.into());
        let identity = WorkIdentity {
            interface_revision: interface_revision(),
            schema_version: schema_version(),
            request_id: "request".into(),
            scope,
            reason_code: "run".into(),
            project_id: PROJECT.into(),
            agent_id: "worker".into(),
            run_id: "run".into(),
            session_id: "session".into(),
            turn_id: Some("turn".into()),
            attempt_id: "attempt".into(),
            request_message_ids: vec![MESSAGE.into()],
            task_ids: vec![],
            runtime_id: "runtime".into(),
            mode: "mode".into(),
            context_identity_ref: "context".into(),
            owner_epoch,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        };
        claim_work(&identity, state.project_store(PROJECT).unwrap()).unwrap();
        Self {
            _root: root,
            data: path,
            state,
            identity,
        }
    }
    fn store(&self) -> &dyn StorePort {
        self.state.project_store(PROJECT).unwrap()
    }
    fn rows(&self, collection: &str) -> Vec<StoredRecord> {
        self.store().list(collection, &|_| true).unwrap()
    }
    fn journal(&self) -> RecoveryJournal {
        recovery_journal(self.state.clone())
            .scoped(PROJECT)
            .unwrap()
    }
    fn stage(&self) {
        stage_reply(
            &self.journal(),
            &StagedReply {
                request_id: "turn".into(),
                run_id: "run".into(),
                owner_epoch: self.identity.owner_epoch,
                finalized: false,
                reply: Envelope {
                    schema_version: "1".into(),
                    message_id: MESSAGE.into(),
                    project_id: PROJECT.into(),
                    from: "agent:worker".into(),
                    to: "human:reviewer".into(),
                    message_type: MessageType::Answer,
                    body: [("reply".into(), text("answer"))].into(),
                    idempotency_key: "key".into(),
                    task_id: None,
                    thread_id: None,
                    correlation_id: None,
                    priority: MessagePriority::Normal,
                    response_required: false,
                    context_policy: None,
                },
            },
        )
        .unwrap();
    }
    fn intent(&self) {
        commit_dispatch_intent(
            &self.journal(),
            &DispatchIntent {
                message_id: MESSAGE.into(),
                request_id: "turn".into(),
                run_id: "run".into(),
                turn_id: "turn".into(),
                attempt_id: "attempt".into(),
                owner_epoch: self.identity.owner_epoch,
                revisions: vec![],
                effect: EffectEvidence::NotSent,
                requested: Default::default(),
            },
        )
        .unwrap();
    }
    fn edit(&self, change: impl Fn(&mut StoredRecord)) {
        let r = self.rows("tasks_messages_recovery").pop().unwrap();
        self.store()
            .update(
                "tasks_messages_recovery",
                &r.id,
                Some(r.version),
                &mut |row| {
                    change(row);
                    Ok(Some(row.clone()))
                },
            )
            .unwrap();
    }
    fn request(&self, id: &str) -> RecoveryReconcileRequest {
        RecoveryReconcileRequest {
            interface_revision: interface_revision(),
            schema_version: schema_version(),
            request_id: id.into(),
            scope: self.identity.scope.clone(),
            reason_code: "recovery".into(),
            recovery_id: id.into(),
            event_id: "event".into(),
            owner_epoch: self.identity.owner_epoch,
            work_ids: vec![MESSAGE.into()],
            checkpoint_revision: 0,
            stop_intent_revision: 0,
            deadline: PlatformDeadline {
                operation_id: "recover".into(),
                phase: "recover".into(),
                remaining_ms: 5000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Verified,
            },
            cancel_ref: "cancel".into(),
        }
    }
    fn observation(&self) -> RecoveryObservation {
        let launch = RecoveryEnvironment {
            scope: self.identity.scope.clone(),
            boot: "boot".into(),
            login: "login".into(),
            compatibility: CompatibilityEvidence {
                runtime_identity: "runtime".into(),
                plugin_version: "1".into(),
                model: "model".into(),
                effort: "medium".into(),
                write_access: false,
                cwd: "cwd".into(),
                mode: "mode".into(),
                selected_runtime_version: "1".into(),
                probe_date: "today".into(),
                evidence_ref: "probe".into(),
                status: CapabilityStatus::Native,
            },
        };
        RecoveryObservation {
            launch: launch.clone(),
            current: launch,
            operation: OperationClock {
                interface_revision: interface_revision(),
                schema_version: schema_version(),
                request_id: "clock".into(),
                scope: self.identity.scope.clone(),
                reason_code: "clock".into(),
                operation_id: "recover".into(),
                boot_identity: "boot".into(),
                owner_epoch: self.identity.owner_epoch,
                started_utc: UNIX_EPOCH,
                remaining_ms: 5000,
                elapsed_awake_ms: 0,
                elapsed_suspend_ms: 0,
                absolute_not_after_utc: None,
                phase: "recover".into(),
                cancel_revision: 0,
                clock_evidence: sample(0),
            },
            last_wall: UNIX_EPOCH,
            sample: sample(100),
            liveness: TreeLivenessStatus::Dead,
            closure: TreeCloseStatus::VerifiedDead,
            replay_safe: true,
        }
    }
    fn provider(&self) -> BoundRecoveryProvider {
        let clock = Arc::new(wefton_process::clock::NativeClock);
        BoundRecoveryProvider::new(Arc::new(production_settlement(
            self.state.clone(),
            clock.clone(),
        )))
        .with_state(self.state.clone(), &self.data)
        .with_clock(clock)
        .with_observation("attempt".into(), self.observation())
    }
    fn run(&self, id: &str) -> RecoveryReconcileResult {
        self.provider().reconcile(&self.request(id)).unwrap()
    }
    fn reopen(&mut self) {
        self.state = open(&self.data);
    }
}

#[test]
fn rec03_evidence_resume_confirmed() {
    let mut r = Rig::new();
    r.stage();
    assert_eq!(r.run("one").status, RecoveryReconcileStatus::Complete);
    assert!(staged_for_work(&r.journal(), MESSAGE).unwrap()[0].finalized);
    assert_eq!(r.rows("recovery-decisions").len(), 1);
    for id in ["two", "three"] {
        r.reopen();
        let result = r.run(id);
        assert_eq!(result.status, RecoveryReconcileStatus::Complete);
        assert_eq!(result.items[0].reason_code, "recovery_resumed");
        assert_eq!(r.rows("settled-replies").len(), 1);
    }
}

#[test]
fn rec03_evidence_failed_settlement_commit() {
    let mut r = Rig::new();
    r.stage();
    let db = rusqlite::Connection::open(r.data.join("projects").join(PROJECT).join("wefton.db"))
        .unwrap();
    db.execute_batch("CREATE TRIGGER deny_finalize BEFORE UPDATE ON records WHEN NEW.collection='tasks-messages-recovery' BEGIN SELECT RAISE(ABORT,'interrupted'); END;").unwrap();
    let result = r.run("failed");
    assert_eq!(result.status, RecoveryReconcileStatus::Pending);
    assert_eq!(result.items[0].reason_code, "recovery_settlement_retry");
    for collection in [
        "settled-replies",
        "reply-settlements",
        "recovery-decisions",
        "audit-obligations",
    ] {
        assert!(r.rows(collection).is_empty(), "{collection}");
    }
    assert!(!staged_for_work(&r.journal(), MESSAGE).unwrap()[0].finalized);
    db.execute_batch("DROP TRIGGER deny_finalize").unwrap();
    drop(db);
    for id in ["retry", "again"] {
        r.reopen();
        assert_eq!(r.run(id).status, RecoveryReconcileStatus::Complete);
        assert_eq!(r.rows("settled-replies").len(), 1)
    }
}

#[test]
fn self_stale_epoch_after_fence() {
    let r = Rig::new();
    r.stage();
    let settlement = production_settlement(
        r.state.clone(),
        Arc::new(wefton_process::clock::NativeClock),
    );
    assert!(
        wefton_sessions::sessions::recovery_identity::verify_claimed_work(&r.identity, r.store())
            .unwrap()
    );
    let row = r.rows("recovery_work_scope").pop().unwrap();
    r.store()
        .update(
            "recovery_work_scope",
            &row.id,
            Some(row.version),
            &mut |v| {
                v.fields.insert(
                    "ownerEpoch".into(),
                    JsonValue::Number(JsonNumber::Unsigned(2)),
                );
                Ok(Some(v.clone()))
            },
        )
        .unwrap();
    let err = settle_recovery(&settlement, &r.identity, MESSAGE, "turn", "pass")
        .err()
        .unwrap();
    assert_eq!(err.details.get("reason"), Some(&text("claim_lost")));
    for collection in [
        "settled-replies",
        "reply-settlements",
        "recovery-decisions",
        "audit-obligations",
    ] {
        assert!(r.rows(collection).is_empty(), "{collection}");
    }
    assert!(!staged_for_work(&r.journal(), MESSAGE).unwrap()[0].finalized);
}

#[test]
fn rec03_evidence_previous_format() {
    let r = Rig::new();
    r.intent();
    r.edit(|row| {
        row.fields.remove("journal_format");
        row.fields.remove("send_state");
    });
    assert_eq!(
        dispatch_intents(&r.journal(), &[MESSAGE.into()]).unwrap()[0].effect,
        EffectEvidence::Unknown
    );
    let held = r.run("old");
    assert_eq!(held.status, RecoveryReconcileStatus::Blocked);
    assert_eq!(held.items[0].reason_code, "recovery_evidence_missing");
    assert!(held.items[0].disposition.is_none());
    let r = Rig::new();
    r.stage();
    r.edit(|row| {
        row.fields.remove("journal_format");
    });
    for id in ["old", "again"] {
        assert_eq!(r.run(id).status, RecoveryReconcileStatus::Complete);
        assert_eq!(r.rows("settled-replies").len(), 1)
    }
    let r = Rig::new();
    r.stage();
    r.edit(|row| {
        row.fields.insert(
            "journal_format".into(),
            JsonValue::Number(JsonNumber::Unsigned(3)),
        );
    });
    assert_eq!(
        r.run("future").items[0].reason_code,
        "recovery_journal_format_unknown"
    );
    assert!(r.rows("settled-replies").is_empty());
}

#[test]
fn self_lost_ack_no_replay() {
    let mut r = Rig::new();
    r.intent();
    r.edit(|row| {
        row.fields.insert("send_state".into(), text("sending"));
    });
    let journal = r.rows("tasks_messages_recovery");
    for id in ["one", "two"] {
        r.reopen();
        let result = r.run(id);
        assert_eq!(result.status, RecoveryReconcileStatus::Blocked);
        assert_eq!(result.items[0].reason_code, "recovery_effect_uncertain");
        assert_eq!(result.items[0].effect_evidence, EffectEvidence::Unknown);
        assert!(result.items[0].disposition.is_none());
        assert_eq!(journal, r.rows("tasks_messages_recovery"));
        assert_eq!(r.rows(HOLDS).len(), 1);
        assert!(r.rows("settled-replies").is_empty());
    }
    assert_eq!(r.rows(HOLDS)[0].fields["lastRecoveryId"], text("two"));
    let inbox: serde_json::Value =
        wefton_state_ports::stall_zero::decode(&r.rows("leader-inbox")[0]).unwrap();
    let pending = inbox["pending"].as_array().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0]["kind"], "recovery.hold");
}

fn command(
    r: &Rig,
    verb: &str,
    project: &str,
    flags: &[&str],
) -> (wefton_cli::cli_output::ExitCode, String) {
    use wefton_feature_ports::commands::GlobalContext;
    let entry = wefton::commands::table()
        .into_iter()
        .find(|entry| entry.group == "session")
        .unwrap();
    let handler = if cfg!(windows) {
        entry.windows
    } else {
        entry.linux
    }
    .unwrap();
    let context = GlobalContext {
        data_dir: r.data.clone(),
        data_source: "flag".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: std::env::consts::OS.into(),
    };
    let args: Vec<_> = ["session", verb, "--project", project]
        .iter()
        .chain(flags)
        .map(|s| s.to_string())
        .collect();
    let mut output = Vec::new();
    let exit = handler(&args, &context, &mut output).unwrap();
    (exit, String::from_utf8(output).unwrap())
}

#[test]
fn session_recovery_refusals_bilingual() {
    use wefton_cli::cli_output::ExitCode;
    let r = Rig::new();
    for verb in ["recover", "holds"] {
        assert_eq!(
            wefton::win_check::handler_target_for_argv(
                "windows",
                "session",
                &["session".into(), verb.into()]
            ),
            wefton::win_check::HandlerTarget::WinStateRoute
        );
        let other = "project_11111111111111111111111111111111";
        let (exit, line) = command(&r, verb, other, &[]);
        assert_eq!(exit, ExitCode::RefusedTerminal);
        assert_eq!(line.lines().count(), 1);
        assert!(
            line.contains("recovery_project_unknown")
                && line.contains("Refused:")
                && line.contains(" / 已拒絕")
        );
        let (exit, json) = command(&r, verb, other, &["--json"]);
        assert_eq!(exit, ExitCode::RefusedTerminal);
        let json: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(json["reason"], "recovery_project_unknown");
        assert_eq!(
            line.trim(),
            format!(
                "recovery_project_unknown {}",
                json["message"].as_str().unwrap()
            )
        );
        assert!(r.rows(HOLDS).is_empty());
    }
    assert!(
        !r.data
            .join("projects/project_11111111111111111111111111111111")
            .exists()
    );
}

#[test]
fn self_second_project_isolated() {
    use wefton_cli::cli_output::ExitCode;
    let r = Rig::new();
    r.stage();
    let other = r.state.project_store(OTHER).unwrap();
    other
        .insert(
            "tasks_messages_recovery",
            &InsertRecord {
                id: "dispatch:other".into(),
                fields: [
                    ("message_id".into(), text(MESSAGE)),
                    ("kind".into(), text("dispatch_intent")),
                ]
                .into(),
            },
        )
        .unwrap();
    let snapshot = || other.list("tasks_messages_recovery", &|_| true).unwrap();
    let initial = snapshot();
    assert_eq!(
        command(&r, "recover", PROJECT, &["--session", "different"]).0,
        ExitCode::Success
    );
    let (exit, line) = command(&r, "recover", PROJECT, &["--dry-run"]);
    assert_eq!(exit, ExitCode::RefusedTerminal, "{line}");
    assert!(
        line.contains("recovery_evidence_missing") && line.contains(" / 已暫停"),
        "{line}"
    );
    for collection in [
        HOLDS,
        "leader-inbox",
        "audit-obligations",
        "settled-replies",
    ] {
        assert!(r.rows(collection).is_empty())
    }
    for _ in 0..2 {
        let (exit, line) = command(&r, "recover", PROJECT, &["--session", "session", "--json"]);
        assert_eq!(exit, ExitCode::RefusedTerminal, "{line}");
        assert!(line.contains("recovery_evidence_missing"), "{line}");
    }
    let (exit, out) = command(&r, "holds", PROJECT, &["--json"]);
    assert_eq!(exit, ExitCode::Success);
    let value: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(value["counts"]["holds"], 1);
    assert_eq!(value["counts"]["replays"], 0);
    assert_eq!(value["holds"][0]["work"], MESSAGE);
    assert_eq!(initial, snapshot());
    assert!(other.list(HOLDS, &|_| true).unwrap().is_empty());
    assert_eq!(
        command(&r, "recover", OTHER, &[]).0,
        ExitCode::RefusedTerminal
    );
    assert_eq!(other.list(HOLDS, &|_| true).unwrap().len(), 1);
}

#[test]
fn rec03_evidence_crash_during_finalize() {
    const ROOT: &str = "WEFTON_TEST_RECOVERY_PROJECT";
    if let Some(path) = std::env::var_os(ROOT) {
        let state = open(std::path::Path::new(&path));
        let settlement =
            production_settlement(state.clone(), Arc::new(wefton_process::clock::NativeClock));
        let journal = recovery_journal(state).scoped(PROJECT).unwrap();
        let reply = staged_for_work(&journal, MESSAGE).unwrap().pop().unwrap();
        wefton_messages::tasks_messages::recovery_ops::commit_staged_reply(&settlement, &reply)
            .unwrap();
        panic!("finalization passed the interruption point");
    }
    let mut r = Rig::new();
    r.stage();
    let dir = r.data.join("projects").join(PROJECT);
    let db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
    db.execute_batch("CREATE TABLE spill(body BLOB);
        CREATE TRIGGER pause_finalize BEFORE UPDATE ON records WHEN NEW.collection='tasks-messages-recovery'
        BEGIN
            INSERT INTO spill VALUES(zeroblob(8388608));
            SELECT max(n) FROM (WITH RECURSIVE wait(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM wait WHERE n<100000000) SELECT n FROM wait);
        END;
        PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
    let mut child = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .arg("rec03_evidence_crash_during_finalize")
        .env(ROOT, &r.data)
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    let wal = dir.join("wefton.db-wal");
    let spilled = loop {
        if std::fs::metadata(&wal).is_ok_and(|m| m.len() > 1024 * 1024) {
            break true;
        }
        if start.elapsed() > Duration::from_secs(60) || child.try_wait().unwrap().is_some() {
            break false;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(child.id() > 1);
    let _ = child.kill();
    child.wait().unwrap();
    assert!(
        spilled,
        "child must reach the journal update in the write transaction"
    );
    db.execute_batch("DROP TRIGGER pause_finalize; DROP TABLE spill;")
        .unwrap();
    drop(db);
    r.reopen();
    for collection in [
        "settled-replies",
        "reply-settlements",
        "audit-obligations",
        "recovery-decisions",
    ] {
        assert!(r.rows(collection).is_empty(), "{collection}");
    }
    assert!(!staged_for_work(&r.journal(), MESSAGE).unwrap()[0].finalized);
    assert_eq!(r.run("retry").status, RecoveryReconcileStatus::Complete);
    assert_eq!(r.rows("settled-replies").len(), 1);
}

#[test]
fn rec03_evidence_holds_before_any_settlement() {
    type Case = (&'static str, fn(&mut RecoveryObservation));
    let r = Rig::new();
    r.stage();
    let cases: &[Case] = &[
        ("recovery_identity_foreign", |o| {
            o.current.login.push_str("-new")
        }),
        ("recovery_compat_changed", |o| {
            o.current.compatibility.model.push_str("-new")
        }),
        ("recovery_clock_unconfirmed", |o| {
            o.last_wall = UNIX_EPOCH + Duration::from_secs(1)
        }),
        ("recovery_tree_live", |o| {
            o.liveness = TreeLivenessStatus::AliveMatch
        }),
        ("recovery_tree_unconfirmed", |o| {
            o.liveness = TreeLivenessStatus::IdentityMismatch
        }),
        ("recovery_tree_close_failed", |o| {
            o.closure = TreeCloseStatus::Refused
        }),
    ];
    for (reason, alter) in cases {
        let mut o = r.observation();
        alter(&mut o);
        let result = r
            .provider()
            .with_observation("attempt".into(), o)
            .run_pass(&r.request(reason), true)
            .unwrap();
        assert_eq!(result.status, RecoveryReconcileStatus::Blocked);
        assert_eq!(result.items[0].reason_code, *reason);
        assert!(result.items[0].disposition.is_none());
    }
    let mut request = r.request("stale");
    request.owner_epoch = 2;
    let stale = r.provider().run_pass(&request, true).unwrap();
    assert_eq!(stale.items[0].reason_code, "recovery_owner_stale");
    let row = r.rows("recovery_dispatch_claims").pop().unwrap();
    r.store()
        .delete("recovery_dispatch_claims", &row.id, Some(row.version))
        .unwrap();
    let missing = r.run("missing");
    assert_eq!(missing.items[0].reason_code, "recovery_owner_missing");
    assert_eq!(missing.status, RecoveryReconcileStatus::Blocked);
    assert_eq!(r.rows(HOLDS).len(), 1);
    assert!(r.rows("settled-replies").is_empty());
    assert!(r.rows("recovery-decisions").is_empty());
    assert!(!staged_for_work(&r.journal(), MESSAGE).unwrap()[0].finalized);
}

#[test]
fn rec03_evidence_resume_confirmed_production_stage() {
    use wefton_feature_ports::messages::{
        MessageRecovery, ReplySettlement, reply_settlement_audit,
    };
    let mut r = Rig::new();
    let addressed = vec![MESSAGE.to_string()];
    let audit =
        reply_settlement_audit(PROJECT, "worker", MESSAGE, "session", "turn", &addressed).unwrap();
    let reply = ReplySettlement {
        project_id: PROJECT.into(),
        agent_id: "worker".into(),
        message_id: MESSAGE.into(),
        turn_id: "turn".into(),
        runtime_session_id: "session".into(),
        reply: "result".into(),
        early: false,
        addressed_message_ids: addressed,
        audit,
    };
    production_settlement(
        r.state.clone(),
        Arc::new(wefton_process::clock::NativeClock),
    )
    .stage_reply(&reply)
    .unwrap();
    let dry = r.provider().run_pass(&r.request("preview"), true).unwrap();
    assert_eq!(dry.items[0].reason_code, "recovery_would_settle");
    assert!(r.rows("settled-replies").is_empty());
    for id in ["once", "twice"] {
        r.reopen();
        assert_eq!(r.run(id).status, RecoveryReconcileStatus::Complete);
        assert_eq!(r.rows("settled-replies").len(), 1);
        assert_eq!(
            r.rows("reply-settlements")[0].fields["settled"],
            JsonValue::Bool(true)
        );
    }
}

#[test]
fn rec03_missing_ids_report_each_row_without_replaying_or_blocking_other_work() {
    use wefton_cli::cli_output::ExitCode;

    let mut r = Rig::new();
    r.stage();
    for (collection, id, key) in [
        ("tasks_messages_recovery", "dispatch:broken", "run_id"),
        ("reply-settlements", "broken", "session_id"),
    ] {
        r.store()
            .insert(
                collection,
                &InsertRecord {
                    id: id.into(),
                    fields: [
                        (key.into(), text("other-session")),
                        ("message_id".into(), text("  ")),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    let preview = |flags: &[&str]| {
        let (exit, out) = command(&r, "recover", PROJECT, flags);
        assert_eq!(exit, ExitCode::RefusedTerminal, "{out}");
        let value: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(value["status"], "Blocked", "{out}");
        value["items"].as_array().unwrap().clone()
    };
    let items = preview(&["--dry-run", "--json"]);
    assert_eq!(items.len(), 3);
    assert_eq!(
        items.iter().filter(|item| item["work"] == MESSAGE).count(),
        1
    );
    assert!(
        items
            .iter()
            .all(|item| item["reason"] == "recovery_evidence_missing")
    );
    assert_eq!(
        preview(&["--session", "session", "--dry-run", "--json"]).len(),
        1
    );
    assert!(r.rows(HOLDS).is_empty());

    let recover = |r: &Rig| {
        r.provider()
            .recover_project(r.identity.scope.clone(), None, false)
            .unwrap()
    };
    let first = recover(&r);
    assert!(
        first
            .iter()
            .any(|result| result.status == RecoveryReconcileStatus::Complete
                && result.items[0].reason_code == "recovery_settled")
    );
    r.reopen();
    let again = recover(&r);
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].status, RecoveryReconcileStatus::Blocked);
    assert_eq!(again[0].items.len(), 2);
    assert_eq!(r.rows("settled-replies").len(), 1);
    assert_eq!(r.rows("recovery-decisions").len(), 1);
    assert!(
        r.rows(HOLDS).is_empty(),
        "row references are never message ids"
    );
    let (exit, out) = command(&r, "recover", PROJECT, &["--json"]);
    assert_eq!(exit, ExitCode::RefusedTerminal);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&out).unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(r.rows(HOLDS).is_empty());
}

#[test]
fn rec03_broken_dispatch_cannot_use_a_valid_stage_as_replay_proof() {
    let r = Rig::new();
    r.intent();
    r.edit(|row| {
        row.fields.remove("message_id");
    });
    r.stage();
    let item = &r.run("damaged").items[0];
    assert_eq!(item.reason_code, "recovery_evidence_missing");
    assert!(item.disposition.is_none());
    assert!(r.rows("settled-replies").is_empty());
    assert_eq!(r.rows(HOLDS).len(), 1);
}

#[test]
fn rec03_unreadable_production_stage_stays_held_and_the_next_reply_settles() {
    use wefton_feature_ports::messages::{
        MessageRecovery, ReplySettlement, reply_settlement_audit,
    };
    let mut r = Rig::new();
    let mut bad = r.identity.clone();
    bad.attempt_id = "broken-attempt".into();
    bad.run_id = "broken-run".into();
    bad.turn_id = Some("broken-turn".into());
    bad.request_message_ids = vec!["broken-message".into()];
    claim_work(&bad, r.store()).unwrap();
    let addressed = bad.request_message_ids.clone();
    let reply = ReplySettlement {
        project_id: PROJECT.into(),
        agent_id: "worker".into(),
        message_id: "broken-message".into(),
        turn_id: "broken-turn".into(),
        runtime_session_id: "session".into(),
        reply: "result".into(),
        early: false,
        audit: reply_settlement_audit(
            PROJECT,
            "worker",
            "broken-message",
            "session",
            "broken-turn",
            &addressed,
        )
        .unwrap(),
        addressed_message_ids: addressed,
    };
    production_settlement(
        r.state.clone(),
        Arc::new(wefton_process::clock::NativeClock),
    )
    .stage_reply(&reply)
    .unwrap();
    let row = r.rows("reply-settlements").pop().unwrap();
    r.store()
        .update(
            "reply-settlements",
            &row.id,
            Some(row.version),
            &mut |row| {
                row.fields.remove("reply");
                Ok(Some(row.clone()))
            },
        )
        .unwrap();
    r.stage();
    for _ in 0..2 {
        r.reopen();
        let results = r
            .provider()
            .with_observation(bad.attempt_id.clone(), r.observation())
            .recover_project(r.identity.scope.clone(), None, false)
            .unwrap();
        assert!(
            results
                .iter()
                .any(|result| result.status == RecoveryReconcileStatus::Blocked
                    && result.items[0].work_identity_ref == "broken-message"
                    && result.items[0].reason_code == "recovery_evidence_missing")
        );
        assert_eq!(r.rows("settled-replies").len(), 1);
        assert_eq!(
            r.rows("settled-replies")[0].fields["message_id"],
            text(MESSAGE)
        );
        assert_eq!(r.rows(HOLDS).len(), 1);
        assert_eq!(r.rows(HOLDS)[0].fields["work"], text("broken-message"));
    }
}

#[test]
fn rec03_evidence_missing_journal_hold_persists() {
    let r = Rig::new();
    let (exit, out) = command(&r, "recover", PROJECT, &["--json"]);
    assert_eq!(
        exit,
        wefton_cli::cli_output::ExitCode::RefusedTerminal,
        "{out}"
    );
    let hold = r.rows(HOLDS).pop().unwrap();
    assert_eq!(hold.fields["reason"], text("recovery_evidence_missing"));
    r.stage();
    assert_eq!(
        r.run("after-stage").status,
        RecoveryReconcileStatus::Blocked
    );
    assert_eq!(
        r.rows(HOLDS)[0].fields["firstRecoveryId"],
        hold.fields["firstRecoveryId"]
    );
    assert!(r.rows("settled-replies").is_empty());
}

#[test]
fn rec03_evidence_stale_request_cannot_hold_current_owner() {
    let r = Rig::at_epoch(2);
    r.stage();
    let mut old = r.request("old");
    old.owner_epoch = 1;
    let blocked = r.provider().reconcile(&old).unwrap();
    assert_eq!(blocked.status, RecoveryReconcileStatus::Blocked);
    assert_eq!(blocked.items[0].reason_code, "recovery_owner_stale");
    assert!(r.rows("settled-replies").is_empty());
    assert_eq!(r.run("current").status, RecoveryReconcileStatus::Complete);
    assert_eq!(r.rows("settled-replies").len(), 1);
    assert_eq!(r.rows(HOLDS)[0].id, format!("hold:1:{MESSAGE}"));
}

#[test]
fn rec03_evidence_intent_requires_replay_safety() {
    let r = Rig::new();
    r.intent();
    let request = r.request("intent");
    let mut observation = r.observation();
    observation.replay_safe = false;
    let blocked = r
        .provider()
        .with_observation("attempt".into(), observation)
        .run_pass(&request, true)
        .unwrap();
    assert_eq!(blocked.status, RecoveryReconcileStatus::Blocked);
    assert_eq!(blocked.items[0].reason_code, "recovery_effect_uncertain");
    let safe = r.provider().reconcile(&request).unwrap();
    assert_eq!(safe.status, RecoveryReconcileStatus::Pending);
    assert_eq!(safe.items[0].reason_code, "recovery_restart_pending");
    assert!(r.rows("recovery-decisions").is_empty());
    assert!(r.rows(HOLDS).is_empty());
}
