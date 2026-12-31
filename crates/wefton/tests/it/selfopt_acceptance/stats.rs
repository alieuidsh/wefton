//! ACCEPTANCE: SELFOPT
use super::*;
use std::time::{Duration, Instant};
use wefton_foundation::core_error::JsonNumber;
use wefton_state_ports::store::AuditedChange;

fn payload(f: &Fixture) -> Value {
    let rows = f.rows("optimizer-stats");
    if rows.is_empty() {
        return Value::Null;
    }
    serde_json::from_str(rows[0]["payload"].as_str().unwrap()).unwrap()
}

fn database(f: &Fixture) -> rusqlite::Connection {
    rusqlite::Connection::open(
        f.h.data_dir()
            .join("projects")
            .join(PROJECT)
            .join("wefton.db"),
    )
    .unwrap()
}

#[test]
fn selfopt_stats_verdict_and_count_share_the_transaction() {
    let f = Fixture::new();
    let db = database(&f);
    for collection in [
        "optimizer-feed",
        "optimizer-first",
        "optimizer-order",
        "optimizer-stats",
        "quality-events",
        "review-records",
    ] {
        db.execute_batch(&format!(
            "CREATE TRIGGER abort_verdict AFTER INSERT ON records WHEN NEW.collection = '{collection}' \
             BEGIN SELECT RAISE(ABORT, 'verdict test write failed'); END;"
        )).unwrap();
        let attempted = f.record("PASS", false);
        assert!(
            !attempted.status.success(),
            "{collection} did not roll the verdict back"
        );
        assert_eq!(
            payload(&f),
            Value::Null,
            "{collection} left a partial count"
        );
        assert!(
            f.rows("quality-events").is_empty(),
            "{collection} left a partial verdict"
        );
        db.execute_batch("DROP TRIGGER abort_verdict").unwrap();
    }
    assert_success(&f.record("PASS", false));
    let state = payload(&f);
    assert_eq!(state["total"], 1);
    assert_eq!(
        state["counts"]["worker"]["gpt-5.6-terra"],
        json!({"reviews":1, "passes":1})
    );
    assert_eq!(
        state["counts"]["reviewer"]["gpt-5.6-sol"],
        json!({"reviews":1, "passes":1})
    );
    assert_success(&f.record("PASS", false));
    assert_eq!(payload(&f), state);
}

#[cfg(feature = "test-runtime")]
#[test]
fn selfopt_stats_crash_after_commit_counts_once() {
    let f = Fixture::new();
    let pause = f.h.data_dir().join("pause-optimizer-verdict");
    std::fs::create_dir(&pause).unwrap();
    let mut child = harness::ext::wefton_command()
        .args(f.record_args("PASS", false))
        .args(["--close", "--data-dir"])
        .arg(f.h.data_dir())
        .env("WEFTON_ACTOR", "human:operator")
        .env("WEFTON_TEST_REVIEW_LOCK_PAUSE", &pause)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while !pause.join("paused").is_file() && Instant::now() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("review record exited before the pause ({status})");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(child.id() > 1);
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(pause.join("paused").is_file(), "record did not pause");
    assert_eq!(payload(&f)["total"], 1);
    assert_success(&f.record("PASS", false));
    assert_eq!(payload(&f)["total"], 1);
    assert_eq!(f.rows("quality-events").len(), 1);
}

#[test]
fn selfopt_stats_legacy_backfill_is_paged_and_resumes_during_runner_rounds() {
    let f = Fixture::new();
    assert_success(&f.record("PASS", false));
    let request = assign_second(&f);
    f.earlier("legacy", 501, "PASS", "");
    f.round();
    let first = payload(&f);
    let counted = first["total"]
        .as_u64()
        .expect("the runner started backfill");
    assert!((1..=500).contains(&counted), "{first}");
    assert!(first["scan"].is_string());
    assert_eq!(digests(&f), 0);
    assert_success(&f.h.run_cli(&second_args(&f, &request)));
    assert_eq!(payload(&f)["total"], counted + 1);
    assert!(payload(&f)["scan"].is_string());
    for _ in 0..16 {
        f.round();
        if payload(&f)["scan"].is_null() {
            break;
        }
    }
    let ready = payload(&f);
    assert_eq!(ready["total"], 503);
    assert_eq!(
        ready["counts"]["worker"]["gpt-5.6-terra"],
        json!({"reviews":503, "passes":503})
    );
    assert!(ready["scan"].is_null());
    assert_eq!(ready["recent"][0].as_array().unwrap().len(), 40);
    // A mismatched check starts fresh even though verdicts carry marks from
    // the previous projection. The next run can resume the new generation.
    database(&f).execute("UPDATE records SET body=json_set(body, '$.check', 'bad') WHERE collection='optimizer-stats'", []).unwrap();
    f.round();
    assert_ne!(payload(&f)["generation"], ready["generation"]);
    f.index_history();
    assert_eq!(payload(&f)["total"], 503);
}

fn assign_second(f: &Fixture) -> String {
    let state = f.h.state_inputs().state.clone();
    let store = state.project_store(PROJECT).unwrap();
    let text = |s: &str| JsonValue::String(s.into());
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: OTHER.into(),
                fields: [
                    ("projectId".into(), text(PROJECT)),
                    ("assignee".into(), text(AUTHOR)),
                    ("state".into(), text("REPORTED")),
                    ("description".into(), text("review the other task")),
                    (
                        "reportRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    let assigned = f.h.run_cli(&[
        "review",
        "assign",
        OTHER,
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
        "--reviewer",
        REVIEWER,
        "--json",
    ]);
    assert_success(&assigned);
    let assigned: Value = serde_json::from_slice(&assigned.stdout).unwrap();
    assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .into()
}

const OTHER: &str = "task_5123456789abcdef0123456789abcdea";

fn second_args<'a>(f: &'a Fixture, request: &'a str) -> Vec<&'a str> {
    let mut args = f.record_args("PASS", false);
    args[2] = OTHER;
    let last = args.len() - 1;
    args[last] = request;
    args
}

#[test]
fn selfopt_stats_two_verdicts_at_once() {
    let f = Fixture::new();
    let request = assign_second(&f);
    let other = second_args(&f, &request);
    let primary = f.record_args("PASS", false);
    let data = f.h.data_dir();
    let start = std::sync::Barrier::new(2);
    std::thread::scope(|threads| {
        let first = threads.spawn(|| {
            start.wait();
            assert_success(&harness::ext::run_wefton(data, &primary));
        });
        start.wait();
        assert_success(&f.h.run_cli(&other));
        first.join().unwrap();
    });
    assert_eq!(payload(&f)["total"], 2);
    assert_eq!(payload(&f)["recent"][0].as_array().unwrap().len(), 2);
}

#[test]
fn selfopt_stats_hot_paths_at_ten_and_ten_thousand_verdicts() {
    let source = Fixture::new();
    assert_success(&source.record("PASS", false));
    let state = source.h.state_inputs().state.clone();
    let template = state
        .project_store(PROJECT)
        .unwrap()
        .list_page("quality-events", "", 1)
        .unwrap()
        .remove(0);
    let measure = |n: usize| {
        let f = Fixture::new();
        let state = f.h.state_inputs().state.clone();
        let store = state.project_store(PROJECT).unwrap();
        // Keep each other collection the same size so the measurement isolates
        // historical verdicts. These are follow-up verdicts for one old task.
        for batch in (0..n).step_by(500) {
            let changes = (batch..(batch + 500).min(n))
                .map(|i| {
                    let mut fields = template.fields.clone();
                    fields.remove("optimizerCounted");
                    let id = format!("old-{i:05}");
                    for key in ["event_id", "review_id"] {
                        fields.insert(key.into(), JsonValue::String(id.clone()));
                    }
                    fields.insert(
                        "round".into(),
                        JsonValue::Number(JsonNumber::Unsigned(i as u64 + 1)),
                    );
                    AuditedChange::Insert {
                        collection: "quality-events".into(),
                        record: InsertRecord { id, fields },
                    }
                })
                .collect::<Vec<_>>();
            store.commit_batch(&changes).unwrap();
        }
        f.index_history();
        let start = Instant::now();
        assert_success(&f.record("PASS", false));
        let record = start.elapsed();
        let start = Instant::now();
        f.round();
        let round = start.elapsed();
        eprintln!(
            "SELFOPT-PERF prior_verdicts={n} record_ms={} round_ms={} binary={}",
            record.as_millis(),
            round.as_millis(),
            env!("CARGO_BIN_EXE_wefton")
        );
        (record, round, payload(&f)["total"].as_u64())
    };
    let (record_small, round_small, count_small) = measure(10);
    let (record_large, round_large, count_large) = measure(10_000);
    assert!(record_large < record_small * 3 + Duration::from_millis(250));
    assert!(round_large < round_small * 3 + Duration::from_millis(250));
    assert_eq!((count_small, count_large), (Some(11), Some(10_001)));
}

#[test]
fn selfopt_stats_runner_round_keeps_going_while_control_is_locked() {
    let f = Fixture::new();
    assert_success(&f.record("PASS", false));
    std::fs::write(f.h.data_dir().join("optimizer.json"), "{}").unwrap();
    let lock = std::fs::File::create(f.h.data_dir().join("optimizer.lock")).unwrap();
    lock.lock().unwrap();
    let mut child = harness::ext::wefton_command()
        .args([
            "runner",
            "run",
            "--once",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--data-dir",
        ])
        .arg(f.h.data_dir())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() >= deadline {
            assert!(child.id() > 1);
            child.kill().unwrap();
            child.wait().unwrap();
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(
        status.is_some_and(|status| status.success()),
        "runner waited for the optimizer lock"
    );
}
