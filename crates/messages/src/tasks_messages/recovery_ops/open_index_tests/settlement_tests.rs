use super::*;

const R6_PROJECT: &str = "project_00000000000000000000000000000001";

/// Harness: a real file store behind project scoping, with a
/// real audit log so production settle commits land.
fn r6_ports(dir: &std::path::Path) -> std::sync::Arc<wefton_storage::st_store::StorageStatePorts> {
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};
    // The audit barrier takes a lock file under locks/: the pin
    // helper makes the folder (no std::fs in this crate, S2).
    let pin = wefton_storage::st_must_exist::pin_data_dir(dir).unwrap();
    pin.create_below(&dir.join("locks")).unwrap();
    let store = open_file_store(FileStoreOptions {
        dir: dir.to_path_buf(),
        lock_timeout: std::time::Duration::from_secs(30),
        max_cache_bytes: 0,
    });
    let audit = open_audit_log(AuditLogOptions {
        file: dir.join("audit.jsonl"),
        lock_timeout: std::time::Duration::from_secs(30),
        max_segment_bytes: 5_242_880,
    });
    std::sync::Arc::new(storage_state_ports(
        store,
        audit,
        Box::new(wefton_testkit::filesystem::FakeFilesystemPort::new()),
        Box::new(wefton_testkit::credentials::FakeCredentialPort::new()),
    ))
}

fn r6_settlement(
    ports: &std::sync::Arc<wefton_storage::st_store::StorageStatePorts>,
) -> RecoverySettlement {
    crate::tasks_messages::recovery_settlement::production_settlement(
        ports.clone(),
        std::sync::Arc::new(wefton_testkit::clock::FakeClock::new(1_700_000_000)),
    )
}

fn r6_rig() -> (
    tempfile::TempDir,
    std::sync::Arc<wefton_storage::st_store::StorageStatePorts>,
    RecoverySettlement,
) {
    use wefton_state_ports::store::StatePorts;
    let dir = tempfile::tempdir().unwrap();
    let ports = r6_ports(dir.path());
    ports
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: R6_PROJECT.into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    let settlement = r6_settlement(&ports);
    (dir, ports, settlement)
}

fn r6_reply(message: &str, session: &str, turn: &str) -> ReplySettlement {
    use wefton_feature_ports::messages::{ReplySettlement, reply_settlement_audit};
    let addressed = vec![message.to_string()];
    ReplySettlement {
        project_id: R6_PROJECT.into(),
        agent_id: "agent-1".into(),
        message_id: message.into(),
        turn_id: turn.into(),
        runtime_session_id: session.into(),
        reply: format!("answer {turn}"),
        early: false,
        addressed_message_ids: addressed.clone(),
        audit: reply_settlement_audit(R6_PROJECT, "agent-1", message, session, turn, &addressed)
            .unwrap(),
    }
}

/// A message a turn took, so recovery owns it.
fn r6_seed_message(store: &dyn StorePort, message: &str) {
    use wefton_foundation::core_error::JsonNumber;
    store
        .insert(
            "messages",
            &InsertRecord {
                id: message.into(),
                fields: BTreeMap::from([
                    ("project_id".into(), JsonValue::String(R6_PROJECT.into())),
                    ("message_id".into(), JsonValue::String(message.into())),
                    ("idempotency_key".into(), JsonValue::String(message.into())),
                    ("delivery_state".into(), JsonValue::String("ROUTED".into())),
                    ("from".into(), JsonValue::String("human:test".into())),
                    ("to".into(), JsonValue::String("agent_break".into())),
                    ("type".into(), JsonValue::String("TASK_ASSIGN".into())),
                    ("priority".into(), JsonValue::String("normal".into())),
                    ("schema_version".into(), JsonValue::String("1".into())),
                    (
                        "queued_at".into(),
                        JsonValue::String("2026-01-01T00:00:00.000Z".into()),
                    ),
                    ("response_required".into(), JsonValue::Bool(false)),
                    ("correlation_id".into(), JsonValue::Null),
                    ("thread_id".into(), JsonValue::Null),
                    ("outcome".into(), JsonValue::Null),
                    (
                        "body".into(),
                        JsonValue::Object(BTreeMap::from([(
                            "text".into(),
                            JsonValue::String("do the thing".into()),
                        )])),
                    ),
                    ("seq".into(), JsonValue::Number(JsonNumber::Unsigned(1))),
                ]),
            },
        )
        .unwrap();
}

#[test]
fn settled_assignment_releases_only_its_own_queued_run() {
    use wefton_feature_ports::messages::MessageRecovery;
    use wefton_state_ports::store::StatePorts;
    let (_dir, ports, settlement) = r6_rig();
    let store = ports.project_store(R6_PROJECT).unwrap();
    let string = |s: &str| JsonValue::String(s.to_owned());
    let put = |collection, id: &str, fields: &[(&str, &str)]| {
        store
            .insert(
                collection,
                &InsertRecord {
                    id: id.into(),
                    fields: fields
                        .iter()
                        .map(|(k, v)| (k.to_string(), string(v)))
                        .collect(),
                },
            )
            .unwrap();
    };
    put(
        "tasks",
        "t",
        &[("projectId", R6_PROJECT), ("assignee", "agent-1")],
    );
    r6_seed_message(store, "m");
    store
        .update("messages", "m", None, &mut |row| {
            for (key, value) in [
                ("to", "agent-1"),
                ("task_id", "t"),
                ("route_run_id", "r"),
                ("route_turn_id", "turn"),
            ] {
                row.fields.insert(key.into(), string(value));
            }
            Ok(None)
        })
        .unwrap();
    for (run, message) in [("r", "m"), ("next", "new")] {
        put(
            "runs",
            run,
            &[
                ("runId", run),
                ("agentId", "agent-1"),
                ("taskId", "t"),
                ("projectId", R6_PROJECT),
                ("requestMessageId", message),
                ("status", "queued"),
            ],
        );
    }
    let reply = r6_reply("m", "session", "turn");
    settlement.stage_reply(&reply).unwrap();
    for _ in 0..2 {
        settlement.settle_reply(&reply).unwrap();
        let status = |id| store.get("runs", id).unwrap().unwrap().fields["status"].clone();
        assert_eq!(status("r"), string("completed"));
        assert_eq!(status("next"), string("queued"));
    }
}

/// The probe: a stage written behind the saved
/// cursor is found, because the stage files its open row in the same
/// commit. (the read found 0, the message requeued
/// and the turn ran twice).
#[test]
fn rv_stage_written_behind_the_cursor_is_found() {
    use wefton_feature_ports::messages::MessageRecovery;
    use wefton_state_ports::store::StatePorts;
    let (_dir, ports, settlement) = r6_rig();
    let store = ports.project_store(R6_PROJECT).unwrap();
    r6_seed_message(store, "m-probe-1");
    r6_seed_message(store, "m-probe-2");
    settlement
        .stage_reply(&r6_reply("m-probe-1", "session1", "turn-9"))
        .unwrap();
    let found = unsettled_stage_for(store, "m-probe-1").unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, "8:session1turn-9");
    // Sorts before the walked cursor ("...turn-10" < "...turn-9").
    settlement
        .stage_reply(&r6_reply("m-probe-2", "session1", "turn-10"))
        .unwrap();
    let found = unsettled_stage_for(store, "m-probe-2").unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, "8:session1turn-10");
    // The first message is still there, once.
    assert_eq!(unsettled_stage_for(store, "m-probe-1").unwrap().len(), 1);
    // The real entry settles the recorded reply; it never requeues.
    let outcome =
        recover_interrupted_message(&settlement, "m-probe-2", "run-probe", "recovery:test")
            .unwrap();
    assert_eq!(outcome, InterruptedMessage::Settled);
}

/// Many stages whose ids sort falling, then in shuffled
/// order, are all found with a read between each.
/// (every stage behind the cursor was missed).
#[test]
fn stages_in_falling_and_random_id_order_are_all_found() {
    use wefton_feature_ports::messages::MessageRecovery;
    use wefton_state_ports::store::StatePorts;
    let (_dir, ports, settlement) = r6_rig();
    let store = ports.project_store(R6_PROJECT).unwrap();
    r6_seed_message(store, "m-fall");
    // Falling id order: turn-9 first, turn-0 last.
    for (count, turn) in (0..10).rev().enumerate() {
        let id = format!("turn-{turn}");
        settlement
            .stage_reply(&r6_reply("m-fall", "session1", &id))
            .unwrap();
        let found = unsettled_stage_for(store, "m-fall").unwrap();
        assert_eq!(found.len(), count + 1, "after staging {id}");
    }
    r6_seed_message(store, "m-shuffle");
    // Shuffled order of 20 turns: stride 7 over 20 is a permutation,
    // fixed, with no clock in it. Its own session: a stage id names
    // the session and the turn, so restaging one for another message
    // is rightly refused.
    let order: Vec<usize> = (0..20).map(|slot| (slot * 7) % 20).collect();
    for (count, turn) in order.iter().enumerate() {
        let id = format!("turn-{turn}");
        settlement
            .stage_reply(&r6_reply("m-shuffle", "session2", &id))
            .unwrap();
        let found = unsettled_stage_for(store, "m-shuffle").unwrap();
        assert_eq!(found.len(), count + 1, "after staging {id}");
    }
    // Both messages settle from their recorded replies.
    for message in ["m-fall", "m-shuffle"] {
        let outcome =
            recover_interrupted_message(&settlement, message, "run-shapes", "recovery:test")
                .unwrap();
        assert_eq!(outcome, InterruptedMessage::Settled, "{message}");
    }
}

/// A kill between the stage and the settle loses nothing:
/// reopening (no memory survives a kill) still recovers the recorded
/// reply and settles exactly once.
#[test]
fn kill_between_stage_and_settle_recovers_the_recorded_reply() {
    use wefton_feature_ports::messages::MessageRecovery;
    use wefton_state_ports::store::StatePorts;
    let dir = tempfile::tempdir().unwrap();
    let ports = r6_ports(dir.path());
    ports
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: R6_PROJECT.into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    let settlement = r6_settlement(&ports);
    r6_seed_message(ports.project_store(R6_PROJECT).unwrap(), "m-kill");
    settlement
        .stage_reply(&r6_reply("m-kill", "session1", "turn-1"))
        .unwrap();
    // The kill: every handle drops, nothing in memory survives.
    drop(settlement);
    drop(ports);
    // A new process opens the same store.
    let ports = r6_ports(dir.path());
    let settlement = r6_settlement(&ports);
    let outcome =
        recover_interrupted_message(&settlement, "m-kill", "run-kill", "recovery:test").unwrap();
    assert_eq!(outcome, InterruptedMessage::Settled);
    // Exactly once: one settled reply holding the staged bytes, and
    // a second round adds nothing.
    let project = ports.project_store(R6_PROJECT).unwrap();
    let settled = project.list("settled-replies", &|_| true).unwrap();
    assert_eq!(settled.len(), 1);
    assert_eq!(
        settled[0].fields.get("reply"),
        Some(&JsonValue::String("answer turn-1".into()))
    );
    recover_interrupted_message(&settlement, "m-kill", "run-kill", "recovery:test").unwrap();
    assert_eq!(project.list("settled-replies", &|_| true).unwrap().len(), 1);
}

/// An old store with 1,000 rows and no open rows, walked by
/// one process while a second stages new rows behind any cursor: the
/// read finds every unsettled old row and every new one, once.
#[test]
fn old_store_1000_rows_with_new_writes_during_the_walk() {
    use wefton_feature_ports::messages::MessageRecovery;
    use wefton_state_ports::store::StatePorts;
    let dir = tempfile::tempdir().unwrap();
    let ports = r6_ports(dir.path());
    ports
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: R6_PROJECT.into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    let project = ports.project_store(R6_PROJECT).unwrap();
    // 1,000 old rows: 990 settled, 10 unsettled, none with an open row.
    let mut batch = Vec::new();
    for index in 0..1000 {
        let mut fields = BTreeMap::from([(
            "message_id".into(),
            JsonValue::String(format!("old-{index}")),
        )]);
        if index % 100 != 0 {
            fields.insert("settled".into(), JsonValue::Bool(true));
        }
        batch.push(AuditedChange::Insert {
            collection: "reply-settlements".into(),
            record: InsertRecord {
                id: format!("old-stage-{index:06}"),
                fields,
            },
        });
    }
    project.commit_batch(&batch).unwrap();
    for n in 0..10 {
        r6_seed_message(project, &format!("m-new-{n}"));
    }
    // The second process opens the same store.
    let second = r6_ports(dir.path());
    let staging = r6_settlement(&second);
    std::thread::scope(|scope| {
        // The walk: repeated reads while the second process writes.
        // Mid-walk counts grow, so only "never twice" holds here.
        let walker = scope.spawn(|| {
            for _ in 0..5 {
                for n in 0..10 {
                    let old = format!("old-{}", n * 100);
                    assert!(unsettled_stage_for(project, &old).unwrap().len() <= 1);
                    let new = format!("m-new-{n}");
                    assert!(unsettled_stage_for(project, &new).unwrap().len() <= 1);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        });
        let writer = scope.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(5));
            for n in 0..10 {
                // "1:..." sorts before every "old-stage-..." cursor.
                staging
                    .stage_reply(&r6_reply(&format!("m-new-{n}"), "!", &format!("turn-{n}")))
                    .unwrap();
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        });
        writer.join().unwrap();
        walker.join().unwrap();
    });
    // Every unsettled old row and every new row is found, once.
    for n in 0..10 {
        let old = format!("old-{}", n * 100);
        assert_eq!(
            unsettled_stage_for(project, &old).unwrap().len(),
            1,
            "{old}"
        );
        let new = format!("m-new-{n}");
        assert_eq!(
            unsettled_stage_for(project, &new).unwrap().len(),
            1,
            "{new}"
        );
    }
    // And one of the new messages settles from its recorded reply.
    let settlement = r6_settlement(&ports);
    let outcome =
        recover_interrupted_message(&settlement, "m-new-0", "run-walk", "recovery:test").unwrap();
    assert_eq!(outcome, InterruptedMessage::Settled);
}
