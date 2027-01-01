use super::harness::*;
use std::fs::{self, File, FileTimes};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use wefton_feature_ports::messages::{bound_settlement_reply, reply_evidence as evidence};
use wefton_foundation::core_error::JsonValue;
use wefton_maintenance::ops_retention_data::{DataRetentionRequest, prune_data_dir};
use wefton_messages::reply_evidence::{Source, save};
use wefton_state_ports::store::{
    AuditedChange, InsertRecord, StoredRecord, project_lock::ProjectLock,
};

fn request(rig: &Rig) -> DataRetentionRequest {
    let retention = [
        "run_log_days",
        "temp_days",
        "reports_days",
        "reports_max_mb",
        "review_copies_retained_days",
        "review_copies_retained_max_mb",
    ]
    .into_iter()
    .map(|key| (key.into(), noun(1)))
    .collect();
    DataRetentionRequest {
        data_dir: rig.root().into(),
        project: wefton_feature_ports::projects::ProjectRecord {
            id: PROJECT.into(),
            name: "project".into(),
            repo: None,
            policy: JsonValue::Object(
                [(
                    "limits".into(),
                    JsonValue::Object([("retention".into(), JsonValue::Object(retention))].into()),
                )]
                .into(),
            ),
            created_at: UNIX_EPOCH,
        },
        actor: "human:test".into(),
        dry_run: false,
        now: SystemTime::now(),
    }
}

fn source(turn: &str) -> Source<'_> {
    Source {
        project: PROJECT,
        turn,
        agent: REVIEWER,
        message: REQ,
        task: None,
        at: SystemTime::now(),
    }
}

fn old_replies(rig: &Rig, count: usize, bytes: u64, age: Duration) -> PathBuf {
    seed_replies(rig, count, bytes, age, 0)
}

fn seed_replies(rig: &Rig, count: usize, bytes: u64, age: Duration, protected: usize) -> PathBuf {
    let oldest = rig.root().join(evidence::path(PROJECT, "old-0").unwrap());
    fs::create_dir_all(oldest.parent().unwrap()).unwrap();
    let oldest_at = SystemTime::now() - age;
    let mut bindings = Vec::with_capacity(count);
    for index in 0..count {
        let turn = format!("old-{index}");
        let file = File::create(rig.root().join(evidence::path(PROJECT, &turn).unwrap())).unwrap();
        file.set_len(bytes).unwrap();
        file.set_times(
            FileTimes::new().set_modified(oldest_at + Duration::from_secs(index as u64)),
        )
        .unwrap();
        let mut fields = std::collections::BTreeMap::from([("agentId".into(), text(REVIEWER))]);
        if index < protected {
            fields.insert("taskId".into(), text(TASK));
        }
        bindings.push(AuditedChange::Insert {
            collection: evidence::COLLECTION.into(),
            record: InsertRecord { id: turn, fields },
        });
    }
    project_store(rig).commit_batch(&bindings).unwrap();
    oldest
}

fn check_printed_reply(rig: &Rig, saved: &evidence::SavedReply, reply: &str) {
    let display = bound_settlement_reply(reply, Some(saved), None);
    let command = display
        .split_once("print full answer: ")
        .unwrap()
        .1
        .split_once(']')
        .unwrap()
        .0;
    let mut args = command.split_whitespace();
    assert_eq!(args.next(), Some("wefton"));
    let out = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(args)
        .arg("--data-dir")
        .arg(rig.root())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stdout == reply.as_bytes(),
        "the printed reply must match the saved bytes"
    );
}

#[test]
fn long_reply_saves_in_under_one_second_during_a_320_file_retention_pass() {
    let rig = build_rig("longreply while pruning a backlog", &standard_fixture());
    let oldest = old_replies(&rig, 320, 4096, Duration::from_secs(300_000));
    let request = request(&rig);
    let state = rig.state.clone();
    let agents = rig.agents.clone();
    let answer = "完整的回覆\n".repeat(10_000);
    let (saved, waited) = std::thread::scope(|scope| {
        let sweep = scope.spawn(move || prune_data_dir(state.as_ref(), agents.as_ref(), &request));
        let deadline = Instant::now() + Duration::from_secs(3);
        while oldest.exists() && !sweep.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            !oldest.exists(),
            "the sweep must have begun removing the backlog"
        );
        let started = Instant::now();
        let saved = save(rig.state.as_ref(), source("during-retention"), &answer);
        let waited = started.elapsed();
        let result = sweep.join().unwrap().unwrap();
        println!(
            "save during the reply sweep took {waited:?}; sweep counts: {:?}",
            result.counts
        );
        (saved, waited)
    });
    assert!(
        waited < Duration::from_secs(1),
        "save took {waited:?}: {:?}",
        saved.as_ref().err()
    );
    check_printed_reply(&rig, &saved.unwrap(), &answer);
}

#[test]
fn ten_long_reply_writers_keep_unique_files_and_next_retention_restores_the_cap() {
    let rig = build_rig("longreply concurrent fallback", &standard_fixture());
    let oldest = old_replies(&rig, 1, 512 * 1024, Duration::from_secs(3600));
    let request = request(&rig);
    let state = rig.state.as_ref();
    let agents = rig.agents.clone();
    let lock = ProjectLock::acquire(state.store(), PROJECT).unwrap();
    let start = std::sync::Barrier::new(12);
    let answers = std::thread::scope(|scope| {
        let writers: Vec<_> = (0..10)
            .map(|number| {
                let start = &start;
                scope.spawn(move || {
                    let turn = format!("overflow-{number}");
                    let answer = format!("{number}: {}", "a".repeat(72_000));
                    start.wait();
                    let saved = save(state, source(&turn), &answer);
                    (turn, answer, saved)
                })
            })
            .collect();
        let sweep = scope.spawn(|| {
            start.wait();
            prune_data_dir(state, agents.as_ref(), &request)
        });
        start.wait();
        let answers = writers
            .into_iter()
            .map(|writer| writer.join().unwrap())
            .collect::<Vec<_>>();
        lock.release().unwrap();
        sweep.join().unwrap().unwrap();
        answers
    });
    let mut paths = std::collections::HashSet::new();
    for (turn, answer, saved) in answers {
        let saved = saved.unwrap();
        let row = project_store(&rig)
            .get(evidence::COLLECTION, &turn)
            .unwrap()
            .unwrap();
        assert!(row.fields.contains_key("fileId"));
        let path = evidence::bound_path(PROJECT, &row).unwrap();
        assert_ne!(path, evidence::path(PROJECT, &turn).unwrap());
        assert!(paths.insert(path.clone()));
        assert_eq!(fs::read_to_string(rig.root().join(path)).unwrap(), answer);
        assert!(
            bound_settlement_reply(&answer, Some(&saved), None).contains("project lock was busy")
        );
        if turn == "overflow-0" {
            check_printed_reply(&rig, &saved, &answer);
        }
    }
    let next = DataRetentionRequest {
        now: SystemTime::now(),
        ..request
    };
    prune_data_dir(state, rig.agents.as_ref(), &next).unwrap();
    let bytes: u64 = fs::read_dir(oldest.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().metadata().unwrap().len())
        .sum();
    assert!(bytes <= 1024 * 1024, "retention left {bytes} bytes");
    for path in paths {
        assert!(rig.root().join(path).is_file());
    }
}

#[test]
fn reply_evidence_retry_finishes_the_reserved_fallback_file() {
    let rig = build_rig(
        "longreply recover reserved publication",
        &standard_fixture(),
    );
    let state = rig.state.as_ref();
    let lock = ProjectLock::acquire(state.store(), PROJECT).unwrap();
    let answer = "the complete answer";
    std::thread::scope(|scope| {
        scope
            .spawn(|| save(state, source("interrupted-fallback"), answer))
            .join()
            .unwrap()
            .unwrap();
    });
    lock.release().unwrap();
    let row = project_store(&rig)
        .get(evidence::COLLECTION, "interrupted-fallback")
        .unwrap()
        .unwrap();
    assert!(row.fields.contains_key("fileId"));
    let path = rig
        .root()
        .join(evidence::bound_path(PROJECT, &row).unwrap());
    let name = path.file_name().unwrap().to_str().unwrap();
    let staged = path.with_file_name(format!(
        ".{name}.tmp-reply_00000000000000000000000000000000"
    ));
    fs::rename(&path, &staged).unwrap();
    fs::write(&staged, "interrupted write").unwrap();
    File::options()
        .write(true)
        .open(&staged)
        .unwrap()
        .set_times(
            FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(3 * 86_400)),
        )
        .unwrap();
    prune_data_dir(state, rig.agents.as_ref(), &request(&rig)).unwrap();
    assert!(staged.exists());
    save(state, source("interrupted-fallback"), answer).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), answer);
    prune_data_dir(state, rig.agents.as_ref(), &request(&rig)).unwrap();
    assert!(!staged.exists());
    assert_eq!(fs::read_to_string(path).unwrap(), answer);
}

#[test]
fn reply_retention_reaches_expired_reply_behind_200_open_task_bindings() {
    let rig = build_rig("reply retention protected head", &standard_fixture());
    seed_replies(&rig, 201, 8, Duration::from_secs(300_000), 200);
    let expired = rig.root().join(evidence::path(PROJECT, "old-200").unwrap());
    for _ in 0..2 {
        prune_data_dir(rig.state.as_ref(), rig.agents.as_ref(), &request(&rig)).unwrap();
        if !expired.exists() {
            break;
        }
    }
    assert!(
        !expired.exists(),
        "the expired reply behind the protected files was skipped"
    );
    for index in 0..200 {
        assert!(
            rig.root()
                .join(evidence::path(PROJECT, &format!("old-{index}")).unwrap())
                .exists()
        );
    }
}

fn sweep(rig: &Rig) -> wefton_maintenance::ops_retention_data::DataRetentionResult {
    prune_data_dir(rig.state.as_ref(), rig.agents.as_ref(), &request(rig)).unwrap()
}

fn checkpoint(rig: &Rig) -> StoredRecord {
    rig.state
        .store()
        .get("reply-retention", PROJECT)
        .unwrap()
        .unwrap()
}

#[test]
fn reply_retention_advances_past_5000_protected_replies_within_one_second() {
    let rig = build_rig("reply retention 5000 bindings", &standard_fixture());
    seed_replies(&rig, 5000, 256, Duration::from_secs(300_000), 5000);
    let started = Instant::now();
    let result = sweep(&rig);
    let elapsed = started.elapsed();
    println!("retention of 5000 protected replies took {elapsed:?}");
    assert!(elapsed < Duration::from_secs(1));
    assert_eq!(result.counts["reply_evidence.kept"].records, 5000);
    let done = checkpoint(&rig);
    assert_eq!(done.fields["after"], text("reply-old-4999.txt"));
    assert_eq!(done.fields["capProtected"], JsonValue::Bool(true));
    assert_eq!(sweep(&rig).counts["reply_evidence.kept"].records, 5000);
    assert_eq!(checkpoint(&rig).version, done.version);
}

#[test]
fn reply_retention_resumes_the_committed_mark_after_an_interrupted_write() {
    const CRASH_DB: &str = "WEFTON_TEST_REPLY_RETENTION_CRASH_DB";
    if let Some(path) = std::env::var_os(CRASH_DB) {
        let db = rusqlite::Connection::open_with_flags(
            PathBuf::from(path),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )
        .unwrap();
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert_eq!(
            db.execute(
                "UPDATE records SET body=?1 WHERE collection='reply-retention' AND id=?2",
                [r#"{"after":"reply-old-0.txt"}"#, PROJECT],
            )
            .unwrap(),
            1
        );
        // Exit without committing or running the connection's destructor.
        std::process::exit(73);
    }
    let rig = build_rig("reply retention checkpoint restart", &standard_fixture());
    let oldest = old_replies(&rig, 2, 600_000, Duration::from_secs(3600));
    let second = rig.root().join(evidence::path(PROJECT, "old-1").unwrap());
    let lock = ProjectLock::acquire(rig.state.store(), PROJECT).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| sweep(&rig)).join().unwrap();
    });
    lock.release().unwrap();
    assert_eq!(checkpoint(&rig).fields["after"], text("reply-old-1.txt"));

    let child = wefton_testkit::command_from(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("u_verdict_intake::reply_retention::reply_retention_resumes_the_committed_mark_after_an_interrupted_write")
        .env(CRASH_DB, rig.root().join("wefton.db"))
        .status()
        .unwrap();
    assert_eq!(child.code(), Some(73));
    assert_eq!(checkpoint(&rig).fields["after"], text("reply-old-1.txt"));
    let result = sweep(&rig);
    assert_eq!(result.counts["reply_evidence.pruned"].records, 1);
    assert!(!oldest.exists());
    assert!(second.exists());
}

#[test]
fn reply_retention_recovers_a_damaged_mark_from_the_start() {
    let rig = build_rig("reply retention corrupt checkpoint", &standard_fixture());
    let oldest = old_replies(&rig, 2, 600_000, Duration::from_secs(3600));
    put(
        rig.state.store(),
        "reply-retention",
        PROJECT,
        [
            ("after".into(), text("../../damaged")),
            ("successor".into(), text("reply-old-1.txt")),
        ]
        .into(),
    );
    let result = sweep(&rig);
    assert_eq!(result.counts["reply_evidence.pruned"].records, 1);
    assert!(!oldest.exists());
    assert_eq!(checkpoint(&rig).fields["after"], text("reply-old-1.txt"));
}

#[test]
fn reply_retention_cap_warning_appears_in_doctor_and_storage_then_clears() {
    let rig = build_rig("reply retention report", &standard_fixture());
    seed_replies(&rig, 2, 600_000, Duration::from_secs(3600), 2);
    sweep(&rig);
    let report = |command: &str| {
        let mut cli = wefton_testkit::wefton_command_from(env!("CARGO_BIN_EXE_wefton"));
        cli.arg(command).arg("--data-dir").arg(rig.root());
        if command == "doctor" {
            cli.arg("--no-canary")
                .env("WEFTON_DOCTOR_DNS_HOST", "127.0.0.1");
        }
        let output = cli.output().unwrap();
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "{command} produced invalid JSON: {error}; {}",
                String::from_utf8_lossy(&output.stderr)
            )
        })
    };
    assert_eq!(
        report("doctor")["replyRetention"]["projects"],
        serde_json::json!([PROJECT])
    );
    assert_eq!(
        report("status")["storage"]["replyRetention"]["projects"],
        serde_json::json!([PROJECT])
    );
    project_store(&rig)
        .update("tasks", TASK, None, &mut |task| {
            task.fields.insert("state".into(), text("DONE"));
            Ok(None)
        })
        .unwrap();
    assert_eq!(sweep(&rig).counts["reply_evidence.pruned"].records, 1);
    assert!(report("status")["storage"].get("replyRetention").is_none());
}

fn dry_request(rig: &Rig) -> DataRetentionRequest {
    let mut req = request(rig);
    req.dry_run = true;
    req
}

fn dry_sweep(rig: &Rig) -> wefton_maintenance::ops_retention_data::DataRetentionResult {
    prune_data_dir(rig.state.as_ref(), rig.agents.as_ref(), &dry_request(rig)).unwrap()
}

// The reviewer's case, permanent: after one pass saved its mark and newer
// replies arrived, the size bound still removes the oldest first.
#[test]
fn reply_retention_size_bound_removes_oldest_first_after_a_mark() {
    let rig = build_rig("retention cap order", &standard_fixture());
    old_replies(&rig, 3, 400_000, Duration::from_secs(3600));
    let present = |turn: &str| {
        rig.root()
            .join(evidence::path(PROJECT, turn).unwrap())
            .exists()
    };
    sweep(&rig);
    assert!(!present("old-0"), "the oldest reply goes first");
    assert!(present("old-1") && present("old-2"));
    for (turn, age) in [("new-0", 120_u64), ("new-1", 60)] {
        let path = rig.root().join(evidence::path(PROJECT, turn).unwrap());
        let file = File::create(&path).unwrap();
        file.set_len(400_000).unwrap();
        file.set_times(FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(age)))
            .unwrap();
        project_store(&rig)
            .commit_batch(&[AuditedChange::Insert {
                collection: evidence::COLLECTION.into(),
                record: InsertRecord {
                    id: turn.to_string(),
                    fields: std::collections::BTreeMap::from([("agentId".into(), text(REVIEWER))]),
                },
            }])
            .unwrap();
    }
    sweep(&rig);
    assert!(
        present("new-0") && present("new-1"),
        "a newer reply was removed before an older one"
    );
    assert!(!present("old-1") && !present("old-2"));
}

#[test]
fn reply_retention_size_bound_skips_protected_oldest_and_keeps_newer() {
    let rig = build_rig("retention cap protected", &standard_fixture());
    // The oldest reply is bound to the open task; the rest are removable.
    seed_replies(&rig, 4, 400_000, Duration::from_secs(3600), 1);
    let present = |turn: &str| {
        rig.root()
            .join(evidence::path(PROJECT, turn).unwrap())
            .exists()
    };
    let result = sweep(&rig);
    assert_eq!(result.counts["reply_evidence.pruned"].records, 1);
    assert!(present("old-0"), "the protected oldest stays");
    assert!(!present("old-1"));
    assert!(
        present("old-2") && present("old-3"),
        "what is left is newer than what went"
    );
}

#[test]
fn reply_retention_open_work_does_not_evict_all_recent_replies() {
    let rig = build_rig(
        "retention cap preserves recent replies",
        &standard_fixture(),
    );
    seed_replies(&rig, 3, 600_000, Duration::from_secs(3600), 2);
    let present = |turn: &str| {
        rig.root()
            .join(evidence::path(PROJECT, turn).unwrap())
            .exists()
    };
    assert_eq!(dry_sweep(&rig).counts["reply_evidence.pruned"].records, 0);
    for _ in 0..2 {
        sweep(&rig);
        assert!(present("old-0") && present("old-1") && present("old-2"));
    }
    project_store(&rig)
        .update("tasks", TASK, None, &mut |task| {
            task.fields.insert("state".into(), text("DONE"));
            Ok(None)
        })
        .unwrap();
    sweep(&rig);
    assert!(!present("old-0") && !present("old-1") && present("old-2"));
}

#[test]
fn reply_retention_keeps_the_command_in_an_unread_message_until_ack() {
    let rig = build_rig("forwarded reply", &standard_fixture());
    let prefix = old_replies(&rig, 1, 512, Duration::from_secs(300_000));
    let answer = "the only copy of this answer\n".repeat(4000);
    let saved = save(rig.state.as_ref(), source("old-01"), &answer).unwrap();
    let display = bound_settlement_reply(&answer, Some(&saved), None);
    let set_state = |state: &str| {
        project_store(&rig)
            .update("messages", REQ, None, &mut |row| {
                row.fields.insert("delivery_state".into(), text(state));
                row.fields.insert(
                    "body".into(),
                    JsonValue::Object([("text".into(), text(&display))].into()),
                );
                Ok(None)
            })
            .unwrap();
    };
    let prune = |dry_run| {
        let mut request = request(&rig);
        request.now += Duration::from_secs(2 * 86_400);
        request.dry_run = dry_run;
        // An empty evidence directory reports no reply category at all.
        prune_data_dir(rig.state.as_ref(), rig.agents.as_ref(), &request)
            .unwrap()
            .counts
            .get("reply_evidence.pruned")
            .map_or(0, |count| count.records)
    };
    set_state("QUEUED");
    assert_eq!(prune(true), 1);
    assert_eq!(prune(false), 1);
    assert!(!prefix.exists(), "old-01 must not protect old-0");
    set_state("INJECTED");
    assert_eq!(prune(false), 0);
    check_printed_reply(&rig, &saved, &answer);
    set_state("ACKNOWLEDGED");
    assert_eq!(prune(false), 1);
    assert_eq!(prune(false), 0);
}

#[test]
fn reply_retention_checks_notices_beyond_the_first_wait_page() {
    use wefton_state_ports::leader_inbox::{Notice, enqueue, remove_where};
    let rig = build_rig("reply on second inbox page", &standard_fixture());
    let oldest = old_replies(&rig, 2, 64, Duration::from_secs(300_000));
    let store = project_store(&rig);
    for index in 0..65 {
        let notice = Notice {
            id: format!("notice-{index}"),
            kind: "worker_question".into(),
            agent: REVIEWER.into(),
            text: if index == 64 {
                "See `wefton task reply old-0`.".into()
            } else {
                "other".into()
            },
            at_ms: index,
        };
        store
            .commit_batch(&[enqueue(store, PROJECT, notice).unwrap()])
            .unwrap();
    }
    assert_eq!(dry_sweep(&rig).counts["reply_evidence.pruned"].records, 1);
    assert_eq!(sweep(&rig).counts["reply_evidence.pruned"].records, 1);
    assert!(oldest.exists());
    let seen = remove_where(store, PROJECT, |notice| notice.id == "notice-64")
        .unwrap()
        .unwrap();
    store.commit_batch(&[seen]).unwrap();
    assert_eq!(sweep(&rig).counts["reply_evidence.pruned"].records, 1);
    assert!(!oldest.exists());
}

#[test]
fn reply_retention_dry_run_matches_live_cap_removal() {
    let rig = build_rig("retention cap dry run", &standard_fixture());
    old_replies(&rig, 3, 400_000, Duration::from_secs(3600));
    let present = |turn: &str| {
        rig.root()
            .join(evidence::path(PROJECT, turn).unwrap())
            .exists()
    };
    // The dry run has no mark and starts at the oldest, like the live pass.
    assert_eq!(dry_sweep(&rig).counts["reply_evidence.pruned"].records, 1);
    assert!(present("old-0") && present("old-1") && present("old-2"));
    assert_eq!(sweep(&rig).counts["reply_evidence.pruned"].records, 1);
    assert!(!present("old-0"));
    assert!(present("old-1") && present("old-2"));
}
