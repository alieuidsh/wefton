use super::*;

fn task(epoch: u64, revision: u64, state: &str, assignee: &str) -> StoredRecord {
    let number = |value: u64| JsonValue::Number(JsonNumber::Unsigned(value));
    StoredRecord {
        id: "t".into(),
        version: 1,
        fields: [
            ("ownerEpoch", number(epoch)),
            ("reportRevision", number(revision)),
            ("state", JsonValue::String(state.into())),
            ("assignee", JsonValue::String(assignee.into())),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect(),
    }
}

fn held_at_start() -> Held {
    Held {
        mine: [(
            "t".to_string(),
            Holding {
                epoch: 1,
                revision: 2,
            },
        )]
        .into(),
        handed: Default::default(),
        truncated: false,
    }
}

fn intent(held: Held) -> Intent {
    Intent {
        project_id: "p".into(),
        agent_id: "w".into(),
        role: "worker".into(),
        message_id: "m".into(),
        turn_id: "turn".into(),
        session_id: "session".into(),
        early: false,
        reply: String::new(),
        unanswered: String::new(),
        can_continue: false,
        stopped: true,
        processes: Vec::new(),
        held,
    }
}

/// Complete, partial and blocked alike pass this one guard.
#[test]
fn a_report_counts_only_for_what_it_was_made_under() {
    let intent = intent(held_at_start());
    let open = "IN_PROGRESS";
    assert_eq!(
        guard(&task(1, 2, open, "w"), &intent, false),
        Ok(Some(false))
    );
    // Away and back to the same agent is a new assignment.
    assert!(guard(&task(3, 2, open, "w"), &intent, false).is_err());
    assert!(guard(&task(1, 2, open, "x"), &intent, false).is_err());
    // A newer report is never written over.
    assert!(guard(&task(1, 3, open, "w"), &intent, false).is_err());
    assert_eq!(guard(&task(1, 3, open, "w"), &intent, true), Ok(Some(true)));
    assert_eq!(
        guard(&task(1, 3, "REPORTED", "w"), &intent, false),
        Ok(None)
    );
}

/// The first try failed to file and another turn has reported since.
#[test]
fn another_turns_newer_revision_is_not_our_registration() {
    let intent = intent(held_at_start());
    assert!(guard(&task(1, 3, "IN_PROGRESS", "w"), &intent, false).is_err());
}

#[test]
fn a_missing_turn_start_snapshot_does_not_authorize_current_ownership() {
    let intent = intent(Held::default());
    assert!(guard(&task(3, 4, "IN_PROGRESS", "w"), &intent, false).is_err());
}

/// A task the writer did not hold at the start counts when a sentence reached
/// the turn while the writer had it, at that assignment and no other.
#[test]
fn a_task_given_during_the_turn_counts() {
    let intent = intent(Held {
        handed: [(
            "t".to_string(),
            Holding {
                epoch: 3,
                revision: 4,
            },
        )]
        .into(),
        ..Held::default()
    });
    let given =
        |epoch, assignee: &str| guard(&task(epoch, 4, "ASSIGNED", assignee), &intent, false);
    assert_eq!(given(3, "w"), Ok(Some(false)));
    // Given away and back after the sentence: another assignment.
    assert!(given(5, "w").is_err());
    assert!(given(3, "x").is_err());
}

#[test]
fn an_older_sentence_takes_nothing_from_the_start_of_the_turn() {
    let held = |epoch: u64| Holdings::from([("t".to_string(), Holding { epoch, revision: 0 })]);
    let turn = Held {
        mine: held(2),
        handed: held(0),
        truncated: false,
    };
    assert_eq!(turn.at("t", 2).map(|seen| seen.epoch), Some(2));
    assert_eq!(turn.at("t", 0).map(|seen| seen.epoch), Some(0));
    assert_eq!(turn.at("t", 1), None);
    assert_eq!(turn.at("other", 2), None);
}

#[test]
fn holdings_cut_keeps_the_waking_task_and_its_message_epoch() {
    use std::sync::Arc;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    use wefton_execution_ports::clock::ClockPort;

    struct Clock;
    impl ClockPort for Clock {
        fn now(&self) -> SystemTime {
            UNIX_EPOCH
        }
        fn sleep(&self, _: u64) {}
        fn reconcile_clock(
            &self,
            _: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError>
        {
            unreachable!("the holdings read does not reconcile a clock")
        }
        fn deadline_after(&self, remaining: Duration) -> Option<Instant> {
            super::super::super::host_turn_tests::deadline_support::deadline_after(remaining)
        }
    }
    let mut rig = super::super::super::retry_break_tests::rig("", "");
    rig.coordinator._clock = Arc::new(Clock);
    for n in 0..600 {
        rig.store
            .insert(
                "tasks",
                &InsertRecord {
                    id: format!("a{n:03}"),
                    fields: [
                        ("assignee".into(), JsonValue::String("w".into())),
                        ("state".into(), JsonValue::String("ASSIGNED".into())),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    let mut waking = task(4, 2, "ASSIGNED", "w");
    waking.id = "z-waking".into();
    waking
        .fields
        .insert("projectId".into(), JsonValue::String("p1".into()));
    rig.store
        .insert(
            "tasks",
            &InsertRecord {
                id: waking.id.clone(),
                fields: waking.fields,
            },
        )
        .unwrap();
    rig.store
        .insert(
            "messages",
            &InsertRecord {
                id: "m".into(),
                fields: [
                    ("task_id".into(), JsonValue::String("z-waking".into())),
                    (
                        "ownerEpoch".into(),
                        JsonValue::Number(JsonNumber::Unsigned(3)),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    let held = super::held_at_start(&rig.coordinator, "p1", "w", "m").unwrap();
    assert!(held.truncated);
    assert_eq!(held.mine.len(), 512);
    assert_eq!(held.mine.get("z-waking").map(|value| value.epoch), Some(3));
    rig.store
        .update("tasks", "z-waking", None, &mut |row| {
            row.fields
                .insert("assignee".into(), JsonValue::String("other".into()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let held = super::held_at_start(&rig.coordinator, "p1", "w", "m").unwrap();
    assert!(!held.mine.contains_key("z-waking"));
}

#[test]
fn read_fault_kept_file_is_not_treated_as_missing() {
    let error = |code| WeftonError {
        code,
        message: "injected read failure".into(),
        details: Default::default(),
    };
    assert!(pending_read_result(Err(error(ErrorCode::IoError))).is_err());
    assert!(matches!(
        pending_read_result(Err(error(ErrorCode::NotFound))),
        Ok(None)
    ));
}

#[cfg(unix)]
#[test]
fn pending_sweep_continues_past_an_unreadable_file_and_notices_once() {
    use std::sync::Arc;
    use wefton_execution_ports::clock::ClockPort;
    use wefton_state_ports::store::StatePorts;

    struct WithFilesystem {
        inner: Arc<dyn StatePorts>,
        fs: Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    }
    impl StatePorts for WithFilesystem {
        fn store(&self) -> &dyn StorePort {
            self.inner.store()
        }
        fn project_store(&self, id: &str) -> Result<&dyn StorePort, WeftonError> {
            self.inner.project_store(id)
        }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            self.inner.audit()
        }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            self.fs.as_ref()
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            self.inner.credentials()
        }
    }
    struct DeadlineClock(Arc<dyn ClockPort>);
    impl ClockPort for DeadlineClock {
        fn now(&self) -> std::time::SystemTime {
            self.0.now()
        }
        fn sleep(&self, ms: u64) {
            self.0.sleep(ms);
        }
        fn reconcile_clock(
            &self,
            clock: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError>
        {
            self.0.reconcile_clock(clock)
        }
        fn deadline_after(&self, remaining: std::time::Duration) -> Option<std::time::Instant> {
            super::super::super::host_turn_tests::deadline_support::deadline_after(remaining)
        }
    }

    let mut rig = super::super::super::retry_break_tests::rig("", "");
    let data = wefton_testkit::ForceTempDir::new().unwrap();
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(data.path()).unwrap();
    rig.coordinator._store = Arc::new(WithFilesystem {
        inner: rig.coordinator._store.clone(),
        fs: Arc::new(fs),
    });
    rig.coordinator._data_dir = data.path().to_path_buf();
    rig.coordinator._clock = Arc::new(DeadlineClock(rig.coordinator._clock.clone()));
    let folder = data.path().join(FOLDER);
    let root = super::super::boundary(rig.coordinator._store.filesystem(), data.path()).unwrap();
    super::super::ensure_dir(root.as_ref(), Path::new(FOLDER)).unwrap();
    let waiting = super::super::boundary(rig.coordinator._store.filesystem(), &folder).unwrap();
    let mut bad_bytes = Vec::new();
    for turn_id in ["a", "b", "c"] {
        let dir = folder.join(turn_id);
        super::super::ensure_dir(waiting.as_ref(), Path::new(turn_id)).unwrap();
        let mut item = intent(Held::default());
        item.project_id = "p1".into();
        item.turn_id = turn_id.into();
        let fields: serde_json::Map<String, serde_json::Value> = item
            .fields(0)
            .into_iter()
            .map(|(key, value)| (key, to_json(&value)))
            .collect();
        let bytes = serde_json::to_vec(&fields).unwrap();
        let mode = if turn_id == "b" { 0o0 } else { 0o600 };
        wefton_testkit::exec_fixture::write_executable(&dir.join(FILE), &bytes, mode).unwrap();
        if turn_id == "b" {
            bad_bytes = bytes;
        }
    }
    let bad = folder.join("b").join(FILE);
    let mut notices = Vec::new();
    sweep_with_notice(&rig.coordinator, "p1", |id, _| notices.push(id.to_owned())).unwrap();
    assert_eq!(notices, ["b"]);
    assert!(rig.store.get(COLLECTION, "a").unwrap().is_none());
    assert!(rig.store.get(COLLECTION, "b").unwrap().is_none());
    assert!(rig.store.get(COLLECTION, "c").unwrap().is_none());
    assert!(!folder.join("a").exists() && !folder.join("c").exists());
    sweep_with_notice(&rig.coordinator, "p1", |id, _| notices.push(id.to_owned())).unwrap();
    assert_eq!(notices, ["b"], "an ongoing fault is named only once");
    wefton_testkit::exec_fixture::write_executable(&bad, &bad_bytes, 0o600).unwrap();
    sweep_with_notice(&rig.coordinator, "p1", |id, _| notices.push(id.to_owned())).unwrap();
    assert!(rig.store.get(COLLECTION, "b").unwrap().is_none());
    assert!(!folder.join("b").exists());
}
