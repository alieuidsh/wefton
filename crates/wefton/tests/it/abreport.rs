//! ACCEPTANCE:
use serde_json::{Value, json};
use std::{path::Path, process::Output, time::Instant};
use wefton_foundation::runtime_time::parse_iso_time;
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

const PROJECT: &str = "ab-demo";
const DAY: &str = "2026-12-25T00:00:00Z";

fn store(dir: &Path) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: dir.to_owned(),
        lock_timeout: std::time::Duration::from_secs(2),
        max_cache_bytes: 0,
    })
}

fn insert(store: &FileStore, collection: &str, id: &str, body: &Value) {
    let fields = match wefton_storage::st_state_files::parse_json_text(&body.to_string()).unwrap() {
        wefton_foundation::core_error::JsonValue::Object(fields) => fields,
        _ => panic!("fixture fields must be an object"),
    };
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .unwrap();
}

fn project(root: &Path, id: &str) -> FileStore {
    insert(
        &store(root),
        "projects",
        id,
        &json!({
            "name": id,
            "policy": {"limits": {"optimize": {"mode": "off"}}},
        }),
    );
    store(&root.join("projects").join(id))
}

fn run(root: &Path, args: &[&str]) -> Output {
    wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
        .env_remove("WEFTON_PROJECT")
        .env_remove("WEFTON_ACTOR")
        .current_dir(root)
        .args(["optimize", "report", "--data-dir"])
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}

fn report(root: &Path, args: &[&str]) -> Value {
    let output = run(root, args);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn task(store: &FileStore, project: &str, id: &str, agent: &str, tier: &str, state: &str) {
    insert(store, "tasks", id, &task_body(project, agent, tier, state));
}

fn task_body(project: &str, agent: &str, tier: &str, state: &str) -> Value {
    json!({
        "projectId": project,
        "assignee": agent,
        "tier": tier,
        "unitType": "code",
        "dispatchedAt": DAY,
        "updatedAt": "2026-12-25T00:03:00Z",
        "state": state,
        "skills": ["read-tests"],
    })
}

fn verdict(store: &FileStore, task: &str, agent: &str, tier: &str, round: u32, pass: bool) {
    let (event, body) = verdict_body(task, agent, tier, round, pass);
    insert(store, "quality-events", &event, &body);
}

fn verdict_body(task: &str, agent: &str, tier: &str, round: u32, pass: bool) -> (String, Value) {
    let actor = json!({
        "identity": agent,
        "effort": "high",
        "vendor": "example",
        "runtime": "example.cli",
        "reason": null,
        "admitted_choice_id": null,
    });
    let event = format!("{task}-{round}");
    let at = parse_iso_time(DAY)
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let body = json!({
        "event_id": event,
            "event_type": "verdict",
        "project_id": PROJECT,
            "batch": null,
        "task_id": task,
            "request_id": null,
        "review_id": event,
        "artifact_id": task,
            "report_revision": 1,
            "loop_id": null,
            "loop_kind": null,
        "date": {"secs": at + 60 * u64::from(round + 1), "nanos": 0},
        "round": round,
        "purpose": "production",
        "verdict": if pass {"PASS"} else {"FAIL"},
        "author": actor,
            "reviewer": {"identity": "reviewer", "runtime": null, "vendor": null, "effort": null, "reason": null, "admitted_choice_id": null},
        "findings": [],
            "finding_count": 0,
        "brief_had_acceptance_tests": "yes",
            "diff_lines": null,
            "diff_lines_reason": null,
            "touched_file_count": null,
            "snapshot_file_count": null,
        "oversized": false,
        "grader": "model",
        "transcript_refs": [],
        "evidence_refs": [],
        "root_cause_classes": [],
        "fault": "none",
            "audit_of": null,
        "pass_receipt": {"tier": tier},
    });
    (event, body)
}

fn turn(project: &str, id: &str, task: &str, agent: &str, model: &str) -> Value {
    json!({
        "kind": "native-rpc",
        "action": "send_turn",
        "projectId": project,
        "turnId": id,
        "taskIds": [task],
        "agentId": agent,
        "runtimeId": "example.cli",
        "at": "2026-12-25T00:00:30Z",
        "tokensModel": model,
        "tokensIn": 10,
        "tokensCacheWrite": 4,
        "tokensCacheRead": 30,
        "tokensOut": 2,
    })
}

#[test]
fn abreport_cli_compares_tiers_and_prices_all_finished_tasks() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let store = project(root, PROJECT);
    let other = project(root, "ab-other");
    task(
        &other,
        "ab-other",
        "another-task",
        "other-seat",
        "T3",
        "FAILED",
    );
    for model in ["swift", "careful"] {
        insert(&store, "agents", model, &json!({"role": "worker"}));
        for i in 0..8 {
            let id = format!("{model}-{i}");
            let swift = model == "swift";
            task(
                &store,
                PROJECT,
                &id,
                model,
                "T2",
                if swift || i < 4 { "DONE" } else { "FAILED" },
            );
            let initial = format!("{id}-initial");
            let mut counters = turn(PROJECT, &initial, &id, model, model);
            if swift && i == 0 {
                let (review_id, mut body) = verdict_body(&id, model, "T2", 0, true);
                body["optimizerCounted"] = json!(json!({
                    "generation": "fixture",
                    "subject": {"spec": false, "participants": [["worker", "swift"], ["reviewer", "another-model"]]},
                }).to_string());
                insert(&store, "quality-events", &review_id, &body);
                counters["tokensModel"] = Value::Null;
            } else {
                verdict(&store, &id, model, "T2", 0, swift);
            }
            insert(&store, "host-run-records", &initial, &counters);
            if !swift && i < 4 {
                verdict(&store, &id, model, "T2", 1, true);
                let rework = format!("{id}-rework");
                let mut row = turn(PROJECT, &rework, &id, "repair-seat", "repair-model");
                row["at"] = json!("2026-12-25T00:01:30Z");
                insert(&store, "host-run-records", &rework, &row);
            }
        }
    }
    task(&store, PROJECT, "small", "swift", "T1", "DONE");
    verdict(&store, "small", "swift", "T1", 0, true);
    let mut unknown = turn(PROJECT, "unknown", "small", "swift", "swift");
    unknown["tokensCacheWrite"] = Value::Null;
    insert(&store, "host-run-records", "unknown", &unknown);

    let db = root.join("projects").join(PROJECT).join("wefton.db");
    let before = std::fs::read(&db).unwrap();
    let result = report(
        root,
        &[
            "--project",
            PROJECT,
            "--by",
            "model",
            "--since",
            "2026-12-25",
            "--json",
        ],
    );
    let rows = result["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "{result}");
    assert_eq!(rows[0]["tier"], "T1");
    assert_eq!(rows[0]["too_few_to_judge"], true);
    assert_eq!(rows[0]["cost_per_accepted"], Value::Null);
    let careful = &rows[1];
    assert_eq!(careful["choice"], "careful");
    assert_eq!(careful["finished_tasks"], 8);
    assert_eq!(careful["sample_size"], 8);
    assert_eq!(careful["first_review_passes"], 0);
    assert_eq!(careful["accepted_results"], 4);
    assert_eq!(careful["cost_per_accepted"], 84.0);
    assert_eq!(careful["mean_rounds_to_pass"], 2.0);
    assert_eq!(careful["mean_seconds_to_pass"], 120.0);
    assert_eq!(rows[2]["cost_per_accepted"], 28.0);
    let advice = result["recommendations"].as_array().unwrap();
    assert_eq!(advice.len(), 1);
    assert_eq!(advice[0]["choice"], "swift");
    assert!(
        advice[0]["command"]
            .as_str()
            .unwrap()
            .contains("--model swift")
    );
    let text = String::from_utf8(run(root, &["--project", PROJECT]).stdout).unwrap();
    assert!(
        text.contains("too few to judge") && text.contains("not known"),
        "{text}"
    );
    println!("{text}");
    let aggregate = report(root, &["--json"]);
    let outcomes = aggregate["rows"].as_array().unwrap();
    assert_eq!(outcomes.len(), 4, "{aggregate}");
    let empty = report(root, &["--since", "2026-12-26", "--json"]);
    assert_eq!(empty["rows"], json!([]));
    assert_eq!(std::fs::read(db).unwrap(), before);
    assert!(!root.join("optimizer.lock").exists());
}

#[test]
fn abreport_codex_cached_input_is_not_charged_twice() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let store = project(root, PROJECT);
    insert(&store, "agents", "seat", &json!({"role": "worker"}));
    task(&store, PROJECT, "task-cache", "seat", "T2", "DONE");
    verdict(&store, "task-cache", "seat", "T2", 0, true);
    let mut row = turn(PROJECT, "turn-cache", "task-cache", "seat", "model");
    row["runtimeId"] = json!("openai.codex");
    row["tokensIn"] = json!(100);
    row["tokensCacheRead"] = json!(40);
    row["tokensCacheWrite"] = Value::Null;
    row["tokensOut"] = json!(10);
    insert(&store, "host-run-records", "turn-cache", &row);
    let result = report(root, &["--project", PROJECT, "--by", "model", "--json"]);
    assert_eq!(result["rows"][0]["cost_per_accepted"], 114.0, "{result}");
    assert!(result["rows"][0]["tokens_per_accepted"]["cache_write"].is_null());
}

#[test]
fn abreport_cli_groups_metadata_and_withholds_advice_for_overlapping_intervals() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let store = project(root, PROJECT);
    insert(&store, "agents", "seat", &json!({"role": "engineer"}));
    for i in 0..16 {
        let id = format!("task-{i}");
        task(&store, PROJECT, &id, "seat", "T2", "DONE");
        verdict(&store, &id, "seat", "T2", 0, i % 2 == 0);
        if i % 2 == 1 {
            verdict(&store, &id, "seat", "T2", 1, true);
        }
        let model = if i < 8 { "a" } else { "b" };
        let mut counters = turn(PROJECT, &id, &id, "seat", model);
        if model == "b" {
            counters["tokensIn"] = json!(30);
        }
        insert(&store, "host-run-records", &id, &counters);
    }
    let result = report(root, &["--json"]);
    assert_eq!(result["rows"].as_array().unwrap().len(), 2);
    assert_eq!(result["recommendations"], json!([]));
    for (by, choice) in [
        ("effort", "high"),
        ("vendor", "example"),
        ("role", "engineer"),
        ("pack", "read-tests"),
    ] {
        let result = report(root, &["--by", by, "--json"]);
        let rows = result["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{result}");
        assert_eq!(rows[0]["choice"], choice);
        assert_eq!(rows[0]["sample_size"], 16);
    }
    for invalid in [
        ["--by", "price"],
        ["--since", "2026-02-30"],
        ["--unit", "code"],
        ["--project", "../elsewhere"],
    ] {
        assert!(!run(root, &invalid).status.success(), "{invalid:?}");
    }
}

#[test]
#[ignore = "wall-clock benchmark, run separately from concurrent workspace tests"]
fn abreport_cli_scans_100000_turns() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let store = project(root, PROJECT);
    insert(&store, "agents", "seat", &json!({"role": "worker"}));

    let mut db =
        rusqlite::Connection::open(root.join("projects").join(PROJECT).join("wefton.db")).unwrap();
    let tx = db.transaction().unwrap();
    {
        let mut stmt = tx
            .prepare("INSERT INTO records(collection,id,version,body) VALUES(?1,?2,1,?3)")
            .unwrap();
        let task_row = task_body(PROJECT, "seat", "T2", "DONE").to_string();
        let mut body = turn(PROJECT, "placeholder", "placeholder", "seat", "swift");
        body["events"] = json!({"text": 4, "tool_call": 3, "tool_result": 3});
        body["requestMessageIds"] = json!(["msg_0123456789abcdef0123456789abcdef"]);
        body["durationMs"] = json!(5000);
        for i in 0..5_000 {
            let task = format!("task-{i:04}");
            stmt.execute(("tasks", &task, &task_row)).unwrap();
            let (id, verdict) = verdict_body(&task, "seat", "T2", 0, true);
            stmt.execute(("quality-events", &id, verdict.to_string()))
                .unwrap();
            body["taskIds"] = json!([task]);
            for turn in 0..20 {
                let id = format!("turn-{i:04}-{turn:02}");
                body["turnId"] = json!(id);
                stmt.execute(("host-run-records", &id, body.to_string()))
                    .unwrap();
            }
        }
    }
    tx.commit().unwrap();
    drop(db);

    let started = Instant::now();
    let result = report(root, &["--project", PROJECT, "--json"]);
    let elapsed = started.elapsed();
    assert_eq!(result["rows"][0]["sample_size"], 5_000);
    assert_eq!(result["rows"][0]["cost_per_accepted"], 560.0);
    println!(
        "100000 stored turn rows via optimize report in {:.3}s",
        elapsed.as_secs_f64()
    );
}

#[test]
fn abreport_mixed_winner_does_not_pin_an_arbitrary_spawn() {
    let home = tempfile::tempdir().unwrap();
    let store = project(home.path(), PROJECT);
    for (agent, role) in [("first", "worker"), ("second", "reviewer")] {
        insert(&store, "agents", agent, &json!({"role": role}));
        for i in 0..8 {
            let id = format!("{agent}-{i}");
            let win = agent == "first";
            task(
                &store,
                PROJECT,
                &id,
                agent,
                "T2",
                if win || i < 4 { "DONE" } else { "FAILED" },
            );
            let (event, mut body) = verdict_body(&id, agent, "T2", 0, win);
            body["author"]["vendor"] = json!(agent);
            insert(&store, "quality-events", &event, &body);
            if !win && i < 4 {
                verdict(&store, &id, agent, "T2", 1, true);
            }
            let model = if win && i == 3 { "alternate" } else { "common" };
            insert(
                &store,
                "host-run-records",
                &id,
                &turn(PROJECT, &id, &id, agent, model),
            );
        }
    }
    for (by, choice) in [("vendor", "first"), ("role", "worker")] {
        let result = report(home.path(), &["--project", PROJECT, "--by", by, "--json"]);
        let best = &result["recommendations"][0];
        assert_eq!(best["choice"], choice, "{result}");
        assert!(best.get("command").is_none(), "{best}");
    }
}
