//! Seeded optimizer histories exercised through the installed CLI dispatcher.

mod projection;

use rand::{Rng, SeedableRng, rngs::StdRng, seq::SliceRandom};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{Read, Seek},
    ops::Range,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};
use wefton_cli::{cli_output::ExitCode, command_registry::RegisteredCommands};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::{
    AuditedChange, InsertRecord, StorePort, StoredRecord, project_command_once_no_retry,
};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};
use wefton_testkit::clock::FakeClock;

const PROJECT: &str = "project_10000000000000000000000000000000";
const REVIEWER: &str = "agent_10000000000000000000000000000000";
const MODELS: [&str; 2] = ["fixture-model-v1", "fixture-model-v2"];
const EPOCH: u64 = 1_700_000_000;
const SEEDS: u64 = 200;
const VERSION_ROWS: usize = 24;
const ARGS: [&str; 5] = ["optimize", "status", "--project", PROJECT, "--json"];

#[derive(Clone, Copy, Debug)]
enum History {
    T1,
    T2,
    T3,
    T4,
    T5,
    T6,
    T7,
}

#[derive(Clone, Copy)]
enum Failure {
    Check,
    IncidentalCheck,
    Edge,
    Spec,
}

#[derive(Clone, Copy)]
struct Work {
    model: usize,
    hard: bool,
    failure: Option<Failure>,
}

impl Work {
    fn passed_with_check(self) -> bool {
        // The counterfactual check can catch a deterministic error while the
        // worker can still fix it. Incidental check output is just a log.
        matches!(self.failure, None | Some(Failure::Check))
    }

    fn finding(self) -> Value {
        let Some(failure) = self.failure else {
            return json!([]);
        };
        let (class, quote) = match failure {
            Failure::Check => ("process", "test: fixture check failed"),
            Failure::IncidentalCheck => ("process", "test: unrelated fixture output"),
            Failure::Edge => ("edge-case", "fixture edge case"),
            Failure::Spec => ("spec-gap", "fixture requirement"),
        };
        json!([{
            "id": "finding_1", "text": "Synthetic first-review failure",
            "evidence_ref": "fixture", "dimension": null, "severity": "blocking",
            "root_cause_class": class, "fault": "worker", "diagnosis": "reported",
            "actor": REVIEWER, "quote": quote, "location": "fixture:1", "rule_id": "fixture",
            "acceptance": true, "provenance": []
        }])
    }
}

fn work(rng: &mut StdRng, model: usize, profile: &[Option<Failure>]) -> Vec<Work> {
    let mut rows: Vec<_> = profile
        .iter()
        .map(|&failure| Work {
            model,
            hard: rng.random(),
            failure,
        })
        .collect();
    rows.shuffle(rng);
    rows
}

fn generate(history: History, seed: u64) -> Vec<Work> {
    use Failure::{Check, Edge, IncidentalCheck, Spec};
    let mut rng = StdRng::seed_from_u64(seed);
    let checks = rng.random_range(10..=12);
    let mut check = vec![Some(Check); checks];
    check.extend([Some(Edge), Some(Spec)]);
    check.resize(16, None);
    match history {
        History::T1 | History::T7 => work(&mut rng, 0, &check),
        History::T2 => {
            let incidental = rng.random_range(6..=7);
            let mut profile = vec![Some(IncidentalCheck); incidental];
            profile.extend([Some(Edge); 5]);
            profile.resize(16, Some(Spec));
            work(&mut rng, 0, &profile)
        }
        History::T3 => {
            // Either model passes precisely the easy tasks. The assignments
            // give the second model most of the easy work.
            let first_hard = rng.random_range(6..=7);
            let second_hard = rng.random_range(2..=3);
            let mut rows = (0..16)
                .map(|i| {
                    let hard = i < first_hard || (8..8 + second_hard).contains(&i);
                    Work {
                        model: usize::from(i >= 8),
                        hard,
                        failure: hard.then_some(Edge),
                    }
                })
                .collect::<Vec<_>>();
            rows.shuffle(&mut rng);
            rows
        }
        History::T4 => {
            // A lifetime tally favors the old model's edge-case diagnosis.
            // The current model's failures are mostly preventable by a check.
            let mut old = work(&mut rng, 0, &[Some(Edge); VERSION_ROWS]);
            let mut profile = vec![Some(Check); rng.random_range(20..=22)];
            profile.extend([Some(Edge), Some(Spec)]);
            profile.resize(VERSION_ROWS, None);
            old.extend(work(&mut rng, 1, &profile));
            old
        }
        History::T5 | History::T6 => {
            let mut profile = vec![Some(IncidentalCheck); rng.random_range(5..=6)];
            profile.resize(7, None);
            work(&mut rng, 0, &profile)
        }
    }
}

fn fields(value: Value) -> std::collections::BTreeMap<String, JsonValue> {
    let JsonValue::Object(fields) =
        wefton_storage::st_state_files::parse_json_text(&value.to_string()).unwrap()
    else {
        unreachable!("fixture record is an object");
    };
    fields
}

fn record(collection: &str, id: impl Into<String>, value: Value) -> AuditedChange {
    AuditedChange::Insert {
        collection: collection.into(),
        record: InsertRecord {
            id: id.into(),
            fields: fields(value),
        },
    }
}

fn author(model: usize) -> String {
    format!("agent_{:032x}", model + 1)
}

fn verdict(
    id: usize,
    task: Option<&str>,
    row: Work,
    date: u64,
    tokens: Option<u64>,
) -> AuditedChange {
    let passed = row.failure.is_none();
    let id = format!("evt_{id:032x}");
    let findings = row.finding();
    record(
        "quality-events",
        &id,
        json!({
            "event_type": "verdict", "event_id": id, "project_id": PROJECT,
            "task_id": task, "review_id": id, "artifact_id": "fixture",
            "date": {"secs":date,"nanos":0}, "request_id": null, "batch": null,
            "loop_id": null, "loop_kind": null, "report_revision": 1, "round": 0,
            "purpose": "production", "verdict": if passed { "PASS" } else { "FAIL" },
            "author": identity(&author(row.model)), "reviewer": identity(REVIEWER),
            "finding_count": findings.as_array().unwrap().len(), "findings": findings,
            "brief_had_acceptance_tests": "no", "diff_lines": null, "diff_lines_reason": null,
            "touched_file_count": null, "snapshot_file_count": null, "oversized": false,
            "grader": "model", "transcript_refs": [], "evidence_refs": [],
            "root_cause_classes": findings.as_array().unwrap().iter()
                .map(|finding| &finding["root_cause_class"])
                .collect::<Vec<_>>(),
            "fault": if passed { "none" } else { "worker" },
            "audit_of": null, "author_alias": null,
            "pass_receipt": if passed {
                json!({"task_id":task,"tokens_in":tokens,"tokens_out":tokens})
            } else { Value::Null }
        }),
    )
}

fn identity(id: &str) -> Value {
    json!({
        "identity": id, "runtime": "fixture", "vendor": "fixture", "effort": "fixture",
        "reason": null, "admitted_choice_id": null
    })
}

fn populate(history: History, rows: &[Work]) -> Vec<AuditedChange> {
    let mut changes = Vec::new();
    for (model, name) in MODELS.into_iter().enumerate() {
        changes.push(record(
            "agents",
            author(model),
            json!({"role":"worker","modelId":name}),
        ));
    }
    for (i, &row) in rows.iter().enumerate() {
        let task = format!("task_{i:032x}");
        changes.push(record(
            "tasks",
            &task,
            json!({
                "projectId":PROJECT, "unitType":"code", "tier":if row.hard {"T3"} else {"T0"},
                "assignee":author(row.model)
            }),
        ));
        let tokens = (!matches!(history, History::T6)).then_some(100 + i as u64);
        changes.push(verdict(i, Some(&task), row, EPOCH + i as u64, tokens));
    }
    if matches!(history, History::T6) {
        let orphan = "task_10000000000000000000000000000000";
        let duplicate = format!(
            "task_{:032x}",
            rows.iter().position(|row| row.failure.is_none()).unwrap()
        );
        let broken = Work {
            model: 0,
            hard: false,
            failure: Some(Failure::Check),
        };
        changes.push(verdict(100, None, broken, EPOCH + 100, None));
        changes.push(verdict(101, Some(orphan), broken, EPOCH + 101, None));
        changes.push(verdict(102, Some(&duplicate), broken, EPOCH + 102, None));
        for i in 103..105 {
            let task = format!("task_{i:032x}");
            changes.push(record("tasks", &task, json!({"unitType":"code"})));
            changes.push(verdict(i, Some(&task), broken, EPOCH + 20_000, None));
        }
    }
    changes
}

// The oldest published records schema the current store opens. Test data
// arrives without a derived optimizer index, just like an older store.
type Rows = BTreeMap<(String, String), StoredRecord>;

fn legacy_store(dir: &Path, rows: Rows) {
    let mut db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
    db.execute_batch(
        "PRAGMA auto_vacuum=INCREMENTAL;
         PRAGMA synchronous=OFF;
         CREATE TABLE records(collection TEXT NOT NULL, id TEXT NOT NULL, version INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(collection, id));
         PRAGMA user_version=1;",
    ).unwrap();
    write_history(&mut db, rows);
}

// The fixture owns the entire database. Its connection stays open between
// seeds, so every status sees a fresh history without rebuilding the schema.
fn write_history(db: &mut rusqlite::Connection, rows: Rows) {
    let tx = db.transaction().unwrap();
    tx.execute("DELETE FROM records", []).unwrap();
    {
        let mut insert = tx
            .prepare("INSERT INTO records (collection, id, version, body) VALUES (?1, ?2, ?3, ?4)")
            .unwrap();
        for ((collection, id), record) in rows {
            insert
                .execute(rusqlite::params![
                    collection,
                    id,
                    i64::try_from(record.version).unwrap(),
                    wefton_storage::st_audit_log::canonical_json(&JsonValue::Object(record.fields))
                ])
                .unwrap();
        }
    }
    tx.commit().unwrap();
}

fn project_dir(root: &Path) -> PathBuf {
    root.join("projects").join(PROJECT)
}

fn store(dir: PathBuf) -> wefton_storage::st_store::FileStore {
    open_file_store(FileStoreOptions {
        dir,
        lock_timeout: Duration::from_secs(2),
        max_cache_bytes: 0,
    })
}

fn ready_projection(store: &dyn StorePort, clock: &FakeClock) {
    for _ in 0..4 {
        if wefton_review::review::optimizer_stats::rebuild(store, PROJECT, clock)
            .unwrap()
            .ready()
        {
            return;
        }
    }
    panic!("fixture projection did not finish");
}

fn registered(dir: &Path) -> (GlobalContext, RegisteredCommands) {
    fn unused(
        _: &[String],
        _: &GlobalContext,
        _: &mut dyn std::io::Write,
    ) -> Result<ExitCode, wefton_foundation::core_error::WeftonError> {
        unreachable!("only optimize status is invoked")
    }
    let context = GlobalContext {
        data_dir: dir.into(),
        data_source: "explicit".into(),
        actor: None,
        project: None,
        json_output: true,
        platform: std::env::consts::OS.into(),
    };
    let commands = wefton::installed_command_handlers(unused, unused);
    let registry =
        wefton_cli::compose::installed_command_registry(context.clone(), unused, &commands)
            .unwrap();
    (context, registry)
}

fn binary_status(root: &Path) -> Value {
    let mut stdout = tempfile::tempfile().unwrap();
    let mut stderr = tempfile::tempfile().unwrap();
    let mut child = wefton_testkit::wefton_command_from(env!("CARGO_BIN_EXE_wefton"))
        .args(ARGS)
        .arg("--data-dir")
        .arg(root)
        .stdin(Stdio::null())
        .stdout(stdout.try_clone().unwrap())
        .stderr(stderr.try_clone().unwrap())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let exit = loop {
        if let Some(exit) = child.try_wait().unwrap() {
            break exit;
        }
        if Instant::now() >= deadline {
            assert!(child.id() > 1);
            let _ = child.kill();
            let reap_deadline = Instant::now() + Duration::from_secs(60);
            while child.try_wait().unwrap().is_none() && Instant::now() < reap_deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            panic!("optimize status exceeded its fixture deadline");
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    if !exit.success() {
        let mut error = String::new();
        stderr.rewind().unwrap();
        stderr.take(16 * 1024).read_to_string(&mut error).unwrap();
        panic!("optimize status exited with {exit}: {error}");
    }
    stdout.rewind().unwrap();
    serde_json::from_reader(stdout.take(16 * 1024)).unwrap()
}

#[derive(Default, Debug)]
struct Score {
    right: u64,
    silent: u64,
    wrong: u64,
    wrong_counts: u64,
}

impl Score {
    fn add(self, other: Self) -> Self {
        Self {
            right: self.right + other.right,
            silent: self.silent + other.silent,
            wrong: self.wrong + other.wrong,
            wrong_counts: self.wrong_counts + other.wrong_counts,
        }
    }
}

fn run_history(history: History, seeds: Range<u64>) -> Score {
    let mut score = Score::default();
    let clock = FakeClock::new(EPOCH + 10_000);
    let scratch = tempfile::tempdir().unwrap();
    let (mut context, registry) = registered(scratch.path());
    let argv = ARGS.map(str::to_owned);
    let dir = project_dir(scratch.path());
    let mut current = (!matches!(history, History::T7)).then(|| {
        std::fs::create_dir_all(dir.join("locks")).unwrap();
        store(dir.clone())
            .commit_batch(&[record("fixture", "optimizer-history", json!({}))])
            .unwrap();
        let db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
        db.pragma_update(None, "synchronous", "OFF").unwrap();
        db
    });
    for seed in seeds {
        let legacy = current
            .is_none()
            .then(|| tempfile::tempdir_in(scratch.path()).unwrap());
        let root = legacy
            .as_ref()
            .map_or(scratch.path(), tempfile::TempDir::path);
        let dir = project_dir(root);
        let rows = generate(history, seed);
        let fixture = projection::Projection(wefton_testkit::store::FakeStore::new());
        fixture.commit_batch(&populate(history, &rows)).unwrap();
        let store = store(dir.clone());
        if legacy.is_some() {
            std::fs::create_dir_all(dir.join("locks")).unwrap();
            legacy_store(&dir, fixture.0.snapshot());
        }
        if seed > 0 {
            ready_projection(&fixture, &clock);
        }
        if let Some(db) = &mut current {
            write_history(db, fixture.0.snapshot());
        } else if seed > 0 {
            // Opening the original project for a write runs its real schema
            // migration before loading the staged projection.
            project_command_once_no_retry(&store, PROJECT, false, &[], || Ok(())).unwrap();
            let mut db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
            db.pragma_update(None, "synchronous", "OFF").unwrap();
            write_history(&mut db, fixture.0.snapshot());
        }
        if seed == 0 {
            ready_projection(&store, &clock);
        }

        context.data_dir = root.to_path_buf();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code =
            wefton_cli::cli_dispatch::dispatch(&argv, &registry, &context, &mut out, &mut err)
                .unwrap();
        assert_eq!(code, ExitCode::Success, "{}", String::from_utf8_lossy(&err));
        let status: Value = serde_json::from_slice(&out).unwrap();
        if seed == 0 {
            assert_eq!(binary_status(root), status);
        }
        let current = if matches!(history, History::T4) {
            &rows[VERSION_ROWS..]
        } else {
            &rows
        };
        let window = &rows[rows.len().saturating_sub(40)..];
        let actual_passes = window.iter().filter(|row| row.failure.is_none()).count();
        let benefits_from_check = current
            .iter()
            .any(|row| row.failure.is_some() && row.passed_with_check());
        assert_eq!(status["configured"], false);
        assert_eq!(status["experiment_tokens"], 0);
        if status["reviews"] != window.len() || status["passes"] != actual_passes {
            score.wrong_counts += 1;
        }
        match (status["cause"].as_str(), benefits_from_check) {
            (Some("gate"), true) => score.right += 1,
            (None, _) if status["cause"].is_null() => score.silent += 1,
            _ => score.wrong += 1,
        }
    }
    score
}

#[test]
fn optimizer_history_status_matches_synthetic_truth() {
    use History::{T1, T2, T3, T4, T5, T6, T7};
    println!("OLDDATA binary={}", env!("CARGO_BIN_EXE_wefton"));
    let start = Instant::now();
    let results = std::thread::scope(|workers| {
        let current = [T1, T2, T3, T4, T5, T6]
            .map(|history| workers.spawn(move || run_history(history, 0..SEEDS)));
        let legacy = [0, 1, 2, 3].map(|i| {
            let seeds = SEEDS * i / 4..SEEDS * (i + 1) / 4;
            workers.spawn(|| run_history(T7, seeds))
        });
        let legacy_score = legacy
            .map(|worker| worker.join().unwrap())
            .into_iter()
            .fold(Score::default(), Score::add);
        let [t1, t2, t3, t4, t5, t6] = current.map(|worker| worker.join().unwrap());
        [t1, t2, t3, t4, t5, t6, legacy_score]
    });
    for (i, score) in results.iter().enumerate() {
        println!("OLDDATA T{}: {score:?}", i + 1);
    }
    for (i, score) in results.iter().enumerate() {
        let limit = if i == 0 || i == 3 { 5 } else { 0 };
        assert!(score.wrong <= limit, "T{}: {score:?}", i + 1);
        assert_eq!(score.wrong_counts, 0, "T{}: {score:?}", i + 1);
    }
    for i in [0, 3, 6] {
        assert!(
            results[i].right >= SEEDS - 5,
            "T{}: {:?}",
            i + 1,
            results[i]
        );
    }
    // How long it took says how busy the machine was; the runner's own limit
    // ends a test that hangs.
    println!("OLDDATA took {:?}", start.elapsed());
}

#[test]
fn second_look_stats_group_by_first_model_and_charge_only_linked_turns() {
    let root = tempfile::tempdir().unwrap();
    let dir = project_dir(root.path());
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let db = store(dir);
    let sample = |id: &str, first: &str, verdict: &str| {
        record(
            "tasks",
            id,
            json!({
                "projectId":PROJECT, "state":"DONE", "second_look_of":"original",
                "sampleReview":first, "reviews":[{"verdict":verdict}]
            }),
        )
    };
    let turn = |id: &str, tasks: Vec<&str>| {
        record(
            wefton_usage::scorecard::TURN_COLLECTION,
            id,
            json!({
                "projectId":PROJECT, "turnId":id, "kind":"native-rpc","action":"send_turn",
                "taskIds":tasks,"tokensModel":"other-model","runtimeId":"openai.codex",
                "tokensIn":100,"tokensCacheRead":20,"tokensOut":4
            }),
        )
    };
    db.commit_batch(&[
        record(
            "review-records",
            "first",
            json!({"reviewerModel":MODELS[0],"verdict":"PASS"}),
        ),
        record(
            "review-records",
            "another",
            json!({"reviewerModel":MODELS[1],"verdict":"PASS"}),
        ),
        sample("sample-a", "first", "PASS"),
        sample("sample-b", "another", "FAIL"),
        turn("original-turn", vec!["original"]),
        turn("sample-turn", vec!["sample-a"]),
        turn("shared-turn", vec!["sample-b", "original"]),
    ])
    .unwrap();
    let (context, registry) = registered(root.path());
    let args = ["optimize", "stats", "--project", PROJECT, "--json"].map(str::to_owned);
    let read = || {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code =
            wefton_cli::cli_dispatch::dispatch(&args, &registry, &context, &mut out, &mut err)
                .unwrap();
        assert_eq!(code, ExitCode::Success, "{}", String::from_utf8_lossy(&err));
        serde_json::from_slice::<Value>(&out).unwrap()
    };
    let stats = read();
    assert_eq!(stats, read());
    let groups = &stats["reviewers"];
    assert_eq!(groups.as_object().unwrap().len(), 2);
    // 80 uncached input + 20 cached * .1 + 4 output * 5.
    assert_eq!(groups[MODELS[0]]["weighted_tokens"], 102.0);
    assert_eq!(groups[MODELS[0]]["agreed"], 1);
    assert_eq!(groups[MODELS[1]]["missed"], 1);
    assert_eq!(groups[MODELS[1]]["weighted_tokens"], Value::Null);
}
