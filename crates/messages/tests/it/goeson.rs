//! Exercise the actual project lock, SQLite publication and process death.
//! The child tells the parent only that it reached the selected boundary.
use std::path::Path;
use std::time::{Duration, Instant};
use wefton_contracts::request::{Event, Kind, Row, State, Stop};
use wefton_feature_ports::request::load;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_messages::request::{commit_request, wanted};
use wefton_state_ports::store::{
    AuditedChange, InsertRecord, StorePort, project_lock::ProjectLock,
};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

const ID: &str = "repair-confirm:rev";
const DAY: u64 = 86_400_000;
const NOW: u64 = 2 * DAY;
fn store(path: &Path) -> FileStore {
    let locks = path.join("projects/p/locks");
    std::fs::create_dir_all(&locks).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(locks, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    open_file_store(FileStoreOptions {
        dir: path.join("projects/p"),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 0,
    })
}
fn text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}
fn num(n: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(n))
}
fn fields<const N: usize>(
    pairs: [(&str, JsonValue); N],
) -> std::collections::BTreeMap<String, JsonValue> {
    pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}
fn insert<const N: usize>(db: &FileStore, c: &str, id: &str, pairs: [(&str, JsonValue); N]) {
    db.insert(
        c,
        &InsertRecord {
            id: id.into(),
            fields: fields(pairs),
        },
    )
    .unwrap();
}
fn change(db: &FileStore, id: &str, event: Event, now: u64, cut: Option<(&Path, &str)>) -> Row {
    let lock = ProjectLock::acquire(db, "p").unwrap();
    let mut msg = db.get("messages", id).unwrap().unwrap();
    let mut writes = Vec::new();
    let start = matches!(event, Event::Started(_));
    let row = commit_request(db, &lock, &msg, event, now, &mut writes).unwrap();
    if start {
        msg.fields.insert("delivery_state".into(), text("ROUTED"));
        msg.fields
            .insert("route_turn_id".into(), text(row.turn.as_ref().unwrap()));
        writes.push(AuditedChange::Replace {
            collection: "messages".into(),
            record: msg,
        });
    }
    let boundary = |where_: &str| {
        if let Some((dir, phase)) = cut
            && phase == where_
        {
            std::fs::write(dir.join("ready"), b"1").unwrap();
            // The process must remain at this boundary until its parent
            // cuts it. An orphan times out without publishing anything.
            let deadline = Instant::now() + Duration::from_secs(20);
            while let Some(left) = deadline.checked_duration_since(Instant::now()) {
                std::thread::park_timeout(left);
            }
            panic!("parent missed the commit boundary");
        }
    };
    boundary("before");
    if !writes.is_empty() {
        db.commit_batch(&writes).unwrap();
    }
    boundary("after");
    lock.release().unwrap();
    row
}
fn setup(db: &FileStore, kind: Kind, part: bool) -> &'static str {
    let id = if kind == Kind::Confirmation { ID } else { "m" };
    let role = match kind {
        Kind::Dispatcher => "dispatcher",
        Kind::Researcher => "researcher",
        Kind::Review => "reviewer",
        _ => "worker",
    };
    let body = match kind {
        Kind::Review => "review_request",
        Kind::Confirmation => "repair_confirmation",
        Kind::Rework => "rework_request",
        _ => "question",
    };
    let key = wefton_review_rules::review_directives::rework_request_key("t", "rev");
    insert(
        db,
        "agents",
        "a",
        [("role", text(role)), ("projectId", text("p"))],
    );
    insert(db, "leader-record", "p", [("leaderId", text("l"))]);
    insert(
        db,
        "messages",
        id,
        [
            ("project_id", text("p")),
            ("from", text("l")),
            ("to", text("a")),
            ("seq", num(19)),
            ("delivery_state", text("QUEUED")),
            (
                "type",
                text(if kind == Kind::Work {
                    "TASK_ASSIGN"
                } else {
                    "QUESTION"
                }),
            ),
            ("idempotency_key", text(&key)),
            (
                "task_id",
                if kind == Kind::Question {
                    JsonValue::Null
                } else {
                    text("t")
                },
            ),
            (
                "body",
                JsonValue::Object(fields([
                    ("kind", text(body)),
                    ("reviewPart", text(if part { "p1" } else { "_single" })),
                ])),
            ),
        ],
    );
    insert(
        db,
        "runs",
        "run",
        [("requestMessageId", text(id)), ("status", text("queued"))],
    );
    let state = match kind {
        Kind::Review | Kind::Confirmation => "REPORTED",
        Kind::Rework => "IN_PROGRESS",
        Kind::Dispatcher => "PENDING",
        _ => "READY",
    };
    insert(
        db,
        "tasks",
        "t",
        [
            ("projectId", text("p")),
            ("assignee", text("a")),
            ("state", text(state)),
            ("reportRevision", num(1)),
            ("reviewPartsRevision", num(u64::from(part))),
            (
                "reviewRequestMessageId",
                text(if kind == Kind::Review && !part {
                    id
                } else {
                    "older"
                }),
            ),
            ("reviewerAgentId", text("a")),
            ("lastReworkReviewId", text("rev")),
            ("repairConfirmWorker", text("a")),
            ("repairConfirmReview", text("rev")),
            (
                "reviewPartVerdicts",
                JsonValue::Object(fields([("p2", text("PASS"))])),
            ),
            (
                "reviewParts",
                JsonValue::Object(fields([(
                    "p1",
                    JsonValue::Object(fields([("request", text(id)), ("reviewer", text("a"))])),
                )])),
            ),
        ],
    );
    let asked = change(db, id, Event::Asked, NOW, None);
    assert_eq!(asked.kind, kind);
    assert!(wanted(db, &db.get("messages", id).unwrap().unwrap(), &asked).unwrap());
    change(db, id, Event::Started("first".into()), NOW, None);
    id
}

#[test]
fn goeson_crash_child() {
    let Some(path) = std::env::var_os("GOESON_CUT_DIR") else {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    let dir = Path::new(&path);
    let db = store(dir);
    let phase = std::env::var("GOESON_CUT_PHASE").unwrap();
    let id = std::env::var("GOESON_CUT_MESSAGE").unwrap();
    change(
        &db,
        &id,
        Event::Broken("process_exited".into()),
        NOW + 1,
        Some((dir, &phase)),
    );
}

#[test]
fn goeson_kill_either_side_of_commit_every_kind_two_runners() {
    for (kind, part) in [
        (Kind::Work, false),
        (Kind::Question, false),
        (Kind::Review, false),
        (Kind::Review, true),
        (Kind::Rework, false),
        (Kind::Confirmation, false),
        (Kind::Dispatcher, false),
        (Kind::Researcher, false),
    ] {
        for phase in ["before", "after"] {
            let dir = tempfile::tempdir().unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
                    .unwrap();
            }
            let db = store(dir.path());
            let id = setup(&db, kind, part);
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "goeson::goeson_crash_child", "--nocapture"])
                .env("GOESON_CUT_DIR", dir.path())
                .env("GOESON_CUT_PHASE", phase)
                .env("GOESON_CUT_MESSAGE", id)
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            while !dir.path().join("ready").exists() && Instant::now() < deadline {
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "child exited at {phase} for {kind:?}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(child.id() > 1);
            child.kill().unwrap();
            assert!(!child.wait().unwrap().success());
            assert!(dir.path().join("ready").exists());
            let snapshot = load(&db, id).unwrap().unwrap();
            let after = phase == "after";
            assert_eq!(
                snapshot.state,
                if after { State::Waits } else { State::Runs }
            );
            assert_eq!(
                db.get("messages", id).unwrap().unwrap().fields["delivery_state"],
                text(if after { "FAILED" } else { "ROUTED" })
            );
            assert_eq!(
                db.get("runs", "run").unwrap().unwrap().fields["status"],
                text(if after { "interrupted" } else { "running" })
            );
            let broken = change(
                &db,
                id,
                Event::Broken("process_exited".into()),
                NOW + 1,
                None,
            );
            assert_eq!(broken.tries, 1);
            assert_eq!(broken.starts, [NOW]);
            assert_eq!(broken.leader_seq, 19);
            assert_eq!(broken.next_ms, Some(NOW + 10_001));
            let back = change(&db, id, Event::Tick, NOW - DAY, None);
            assert_eq!(back.next_ms, Some(NOW - DAY + 10_000));
            std::thread::scope(|scope| {
                for _ in 0..2 {
                    scope.spawn(|| {
                        change(&db, id, Event::Tick, NOW + DAY, None);
                    });
                }
            });
            let queued = load(&db, id).unwrap().unwrap();
            assert_eq!(queued.state, State::Queued);
            assert_eq!(
                db.get("runs", "run").unwrap().unwrap().fields["status"],
                text("queued")
            );
            let contenders = std::thread::scope(|scope| {
                let join = |turn: &'static str| {
                    let lock = ProjectLock::acquire(&db, "p").unwrap();
                    let mut changes = Vec::new();
                    let message = db.get("messages", id).unwrap().unwrap();
                    let accepted = commit_request(
                        &db,
                        &lock,
                        &message,
                        Event::Started(turn.into()),
                        NOW + DAY,
                        &mut changes,
                    )
                    .is_ok();
                    if accepted {
                        db.commit_batch(&changes).unwrap();
                    }
                    lock.release().unwrap();
                    accepted
                };
                let first = scope.spawn(move || join("a"));
                let second = scope.spawn(move || join("b"));
                [first.join().unwrap(), second.join().unwrap()]
            });
            assert_ne!(contenders[0], contenders[1]);
            assert_eq!(load(&db, id).unwrap().unwrap().starts, [NOW + DAY]);
        }
    }
}

#[test]
fn goeson_only_new_text_and_this_requests_words_reset_the_budget() {
    let dir = tempfile::tempdir().unwrap();
    let db = store(dir.path());
    let id = setup(&db, Kind::Work, false);
    let mut now = NOW;
    for attempt in 0..=4 {
        let name = format!("answer-{attempt}");
        insert(
            &db,
            "messages",
            &name,
            [
                ("project_id", text("p")),
                ("from", text("a")),
                ("task_id", text("t")),
                ("seq", num(20 + attempt)),
                (
                    "body",
                    JsonValue::Object(fields([("text", text("same answer"))])),
                ),
            ],
        );
        let row = change(&db, id, Event::Broken("vendor crashed".into()), now, None);
        assert_eq!(u64::from(row.tries), (attempt + 1).min(4));
        if let Some(due) = row.next_ms {
            now = due;
            change(&db, id, Event::Tick, now, None);
            change(&db, id, Event::Started(name), now, None);
        } else {
            assert_eq!(row.stop, Some(Stop::NoProgress));
        }
    }
    insert(
        &db,
        "messages",
        "other",
        [
            ("project_id", text("p")),
            ("from", text("l")),
            ("to", text("a")),
            ("task_id", text("sibling")),
            ("seq", num(30)),
        ],
    );
    let stopped = change(&db, id, Event::Tick, now, None);
    assert_eq!(stopped.state, State::Stopped);
    assert_eq!(stopped.leader_seq, 19);
    let notices = wefton_state_ports::leader_inbox::peek(&db, "p").0;
    assert_eq!(notices.len(), 1);
    assert!(notices[0].text.contains("vendor crashed"));
    insert(
        &db,
        "messages",
        "here",
        [
            ("project_id", text("p")),
            ("from", text("l")),
            ("to", text("a")),
            ("task_id", text("t")),
            ("seq", num(31)),
            ("correlation_id", text("here")),
        ],
    );
    let resumed = change(&db, id, Event::Tick, now, None);
    assert_eq!(resumed.state, State::Waits);
    assert_eq!(resumed.tries, 1);
    assert_eq!(resumed.starts.len(), 5);
    assert_eq!(resumed.leader_seq, 31);
}

#[test]
fn goeson_queue_release_keeps_the_reservation_and_obeys_the_rolling_cap() {
    let dir = tempfile::tempdir().unwrap();
    let db = store(dir.path());
    let id = setup(&db, Kind::Work, false);
    for n in 1..=12 {
        if n != 1 {
            change(&db, id, Event::Started(n.to_string()), NOW + n, None);
        }
        let lock = ProjectLock::acquire(&db, "p").unwrap();
        let mut queued = db.get("messages", id).unwrap().unwrap();
        queued
            .fields
            .insert("delivery_state".into(), text("QUEUED"));
        queued
            .fields
            .insert("outcome".into(), text("route_released"));
        let mut writes = Vec::new();
        wefton_messages::request::release_to_queue(&db, &lock, queued, NOW + n, &mut writes)
            .unwrap();
        db.commit_batch(&writes).unwrap();
        lock.release().unwrap();
        let row = load(&db, id).unwrap().unwrap();
        assert_eq!(row.tries, 0);
        assert_eq!(row.starts.len(), n as usize);
        assert_eq!(row.told.is_some(), n == 12);
        let msg = db.get("messages", id).unwrap().unwrap();
        let run = db.get("runs", "run").unwrap().unwrap();
        if n == 12 {
            assert_eq!(row.state, State::Stopped);
            assert_eq!(msg.fields["delivery_state"], text("FAILED"));
            assert_eq!(run.fields["status"], text("interrupted"));
        } else {
            assert_eq!(row.state, State::Queued);
            assert_eq!(msg.fields["delivery_state"], text("QUEUED"));
            assert_eq!(run.fields["status"], text("queued"));
        }
    }
}
