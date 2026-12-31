//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use std::path::{Path, PathBuf};
use std::time::Duration;
use wefton_cli::command_registry::OutputHandler;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

const PROJECT: &str = "project_50000000000000000000000000000001";
const AUTHOR: &str = "agent_50000000000000000000000000000002";
const REVIEWER: &str = "agent_50000000000000000000000000000003";
const LEADER: &str = "agent_50000000000000000000000000000004";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn bind(dir: PathBuf) -> FileStore {
    open_file_store(FileStoreOptions {
        dir,
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 0,
    })
}

fn insert(store: &FileStore, collection: &str, id: &str, fields: Vec<(String, JsonValue)>) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields.into_iter().collect(),
            },
        )
        .unwrap();
}

struct Fixture {
    _root: tempfile::TempDir,
    dir: PathBuf,
    store: FileStore,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Review assignment stages read-only copies (`review-copies/...`
        // with `r--------` files under `r-x------` dirs). A plain
        // `remove_dir_all` cannot unlink them, so restore owner write
        // access first; otherwise a failure mid-flow leaves the whole
        // temp dir behind.
        restore_write_access(&self.dir);
    }
}

/// Best-effort bottom-up `u+w`: lets `remove_dir_all` unlink
/// read-only staged copies. Symlinks are left alone.
fn restore_write_access(root: &Path) {
    fn visit(path: &Path) {
        let meta = match std::fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(_) => return,
        };
        if !meta.is_dir() {
            return;
        }
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                visit(&entry.path());
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = meta.permissions().mode() | 0o700;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
        }
    }
    visit(root);
}

fn fresh_fixture(tasks: &[&str]) -> Fixture {
    let root = tempfile::tempdir().expect("fixture temp dir");
    let dir = root.path().join("ledger 測試");
    std::fs::create_dir(&dir).expect("fixture data dir");
    std::fs::write(dir.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    println!("data directory: {}", dir.display());
    let worktree = dir.join("worker");
    std::fs::create_dir(&worktree).expect("fixture worktree");
    std::fs::write(worktree.join("work.txt"), "initial").expect("fixture source");
    harness::git_repo::init_git_repo_with_commit(&worktree);
    let global = bind(dir.clone());
    // No background runner: review assignment queues work, which must not
    // start a detached runner that outlives the test's temp dir.
    // Every seat is of one vendor, and this is about the ledger.
    let review = JsonValue::Object([("diversity".into(), text("off"))].into());
    insert(
        &global,
        "projects",
        PROJECT,
        vec![(
            "policy".into(),
            JsonValue::Object(
                [
                    ("review".into(), review),
                    (
                        "limits".into(),
                        JsonValue::Object(
                            [(
                                "runner".into(),
                                JsonValue::Object(
                                    [("auto_start".into(), JsonValue::Bool(false))].into(),
                                ),
                            )]
                            .into(),
                        ),
                    ),
                ]
                .into(),
            ),
        )],
    );
    let catalog: Vec<JsonValue> = ["gpt-5.6-terra", "gpt-5.6-sol"]
        .iter()
        .map(|model| {
            JsonValue::Object(
                [
                    ("model".into(), text(model)),
                    ("cli".into(), text("openai.codex")),
                    ("cliId".into(), text(model)),
                    (
                        "efforts".into(),
                        JsonValue::Array([text("low"), text("high")].into()),
                    ),
                ]
                .into(),
            )
        })
        .collect();
    insert(
        &global,
        "model-policy",
        "policy",
        vec![("catalog".into(), JsonValue::Array(catalog))],
    );
    let store = bind(dir.join("projects").join(PROJECT));
    for (id, role, model) in [
        (AUTHOR, "worker", "gpt-5.6-terra"),
        (REVIEWER, "reviewer", "gpt-5.6-sol"),
        (LEADER, "leader", "gpt-5.6-terra"),
    ] {
        insert(
            &store,
            "agents",
            id,
            vec![
                ("projectId".into(), text(PROJECT)),
                ("role".into(), text(role)),
                ("name".into(), text(role)),
                ("status".into(), text("IDLE")),
                ("runtimePluginId".into(), text("openai.codex")),
                ("modelId".into(), text(model)),
                ("effort".into(), text("high")),
                ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
                (
                    "modelSelection".into(),
                    JsonValue::Object(
                        [
                            ("model".into(), text("explicit")),
                            ("effort".into(), text("explicit")),
                        ]
                        .into(),
                    ),
                ),
                (
                    "worktree".into(),
                    text(worktree.to_str().expect("worktree path")),
                ),
            ],
        );
    }
    for task in tasks {
        insert(
            &store,
            "tasks",
            task,
            vec![
                ("projectId".into(), text(PROJECT)),
                ("assignee".into(), text(AUTHOR)),
                ("state".into(), text("REPORTED")),
                ("description".into(), text("repair the file")),
                ("summary".into(), text("original report")),
                (
                    "reportRevision".into(),
                    JsonValue::Number(JsonNumber::Unsigned(1)),
                ),
            ],
        );
    }
    Fixture {
        _root: root,
        dir,
        store,
    }
}

fn context_for(dir: &Path) -> GlobalContext {
    GlobalContext {
        data_dir: dir.to_path_buf(),
        data_source: "harness".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    }
}

fn write_findings(dir: &Path, name: &str, body: &str) -> String {
    let path = dir.join(name);
    std::fs::write(&path, body).expect("findings file writes");
    path.to_str().expect("findings path is UTF-8").to_owned()
}

fn quality_event(store: &FileStore, review_id: &str, request_id: &str) -> serde_json::Value {
    let row = store
        .get("quality-events", review_id)
        .expect("quality-events read succeeds")
        .unwrap_or_else(|| panic!("quality-events row {review_id} exists"));
    assert_eq!(
        row.fields.get("request_id"),
        Some(&text(request_id)),
        "quality-events row belongs to the recorded request"
    );
    serde_json::from_str(&wefton_storage::st_audit_log::canonical_json(
        &JsonValue::Object(row.fields),
    ))
    .expect("quality-events row is JSON")
}

fn assign_request_id(handler: &OutputHandler, context: &GlobalContext, task: &str) -> String {
    let argv = vec![
        "review".to_string(),
        "assign".to_string(),
        task.to_string(),
        "--project".to_string(),
        PROJECT.to_string(),
        "--actor".to_string(),
        "human:operator".to_string(),
        "--reviewer".to_string(),
        REVIEWER.to_string(),
        "--json".to_string(),
    ];
    let mut out = Vec::new();
    handler(&argv, context, &mut out).expect("production review assign succeeds");
    serde_json::from_slice::<serde_json::Value>(&out).expect("assign prints JSON")["review_request"]
        ["message_id"]
        .as_str()
        .expect("assign returns the review request")
        .to_owned()
}

#[test]
fn self_opt_findings_production_characterization() {
    let tasks = [
        "task_51000000000000000000000000000001",
        "task_51000000000000000000000000000002",
    ];
    let bodies = [
        "[]",
        r#"[
  {"class":"test-weak","severity":"blocking","fault":"brief","evidence":"first evidence","text":"first finding","cites":"AC-1"},
  {"class":"edge-case","severity":"non-blocking","fault":"engineer","evidence":"second evidence","text":"second finding"}
]"#,
    ];
    for (index, task) in tasks.iter().copied().enumerate() {
        let fx = fresh_fixture(&[task]);
        let handlers = wefton::n01_commands::handlers();
        let (_, handler) = handlers
            .iter()
            .find(|(group, _)| *group == "review")
            .expect("production review handler is registered");
        let context = context_for(&fx.dir);
        let request_id = assign_request_id(handler, &context, task);
        let findings_path =
            write_findings(&fx.dir, &format!("findings-{index}.json"), bodies[index]);
        let signer = format!("agent:{REVIEWER}");
        let record_argv = vec![
            "review".to_string(),
            "record".to_string(),
            task.to_string(),
            "--project".to_string(),
            PROJECT.to_string(),
            "--actor".to_string(),
            signer.clone(),
            "--reviewer".to_string(),
            REVIEWER.to_string(),
            "--verdict".to_string(),
            "PASS".to_string(),
            "--request".to_string(),
            request_id.clone(),
            "--findings-file".to_string(),
            findings_path.clone(),
        ];
        let mut record_out = Vec::new();
        handler(&record_argv, &context, &mut record_out)
            .expect("production review record succeeds");
        let recorded: serde_json::Value =
            serde_json::from_slice(&record_out).expect("record prints JSON");
        let review_id = recorded["reviews"][0]["id"]
            .as_str()
            .expect("record returns the review id")
            .to_owned();
        let event = quality_event(&fx.store, &review_id, &request_id);
        if index == 0 {
            assert_eq!(
                event["findings"],
                serde_json::json!([]),
                "empty input persists no findings"
            );
            assert_eq!(
                event["finding_count"],
                serde_json::json!(0),
                "empty input persists finding_count 0"
            );
            assert_eq!(event["fault"], "none", "empty input derives fault none");
            assert_eq!(
                event["root_cause_classes"],
                serde_json::json!([]),
                "empty input derives no classes"
            );
        } else {
            assert_eq!(
                event["finding_count"],
                serde_json::json!(2),
                "two findings persist count 2"
            );
            let findings = event["findings"]
                .as_array()
                .expect("persisted findings array");
            assert_eq!(findings.len(), 2, "two findings persist in order");
            assert_eq!(findings[0]["id"], "finding-1");
            assert_eq!(findings[0]["text"], "first finding");
            assert_eq!(findings[0]["evidence_ref"], "first evidence");
            assert_eq!(findings[0]["quote"], "first evidence");
            assert!(
                findings[0]["dimension"].is_null(),
                "dimension persists null"
            );
            assert_eq!(findings[0]["severity"], "blocking");
            assert_eq!(findings[0]["root_cause_class"], "test-weak");
            assert_eq!(findings[0]["fault"], "brief");
            assert_eq!(findings[0]["diagnosis"], "reported");
            assert_eq!(findings[0]["actor"], REVIEWER);
            assert_eq!(findings[0]["location"], "");
            assert_eq!(
                findings[0]["acceptance"], true,
                "non-empty cites means acceptance"
            );
            assert_eq!(findings[0]["provenance"], serde_json::json!([]));
            assert_eq!(findings[1]["id"], "finding-2");
            assert_eq!(findings[1]["text"], "second finding");
            assert_eq!(findings[1]["evidence_ref"], "second evidence");
            assert_eq!(findings[1]["quote"], "second evidence");
            assert!(
                findings[1]["dimension"].is_null(),
                "dimension persists null"
            );
            assert_eq!(findings[1]["severity"], "non-blocking");
            assert_eq!(findings[1]["root_cause_class"], "edge-case");
            assert_eq!(
                findings[1]["fault"], "worker",
                "engineer input persists as worker"
            );
            assert_eq!(findings[1]["diagnosis"], "reported");
            assert_eq!(findings[1]["actor"], REVIEWER);
            assert_eq!(findings[1]["location"], "");
            assert_eq!(
                findings[1]["acceptance"], false,
                "missing cites means no acceptance"
            );
            assert_eq!(findings[1]["provenance"], serde_json::json!([]));
            let event_id = event["event_id"]
                .as_str()
                .expect("persisted verdict event id");
            for finding in findings {
                let rule_id = finding["rule_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .expect("persisted finding links to a feedback rule");
                let rule = fx
                    .store
                    .get("review-feedback-rules", rule_id)
                    .expect("read linked feedback rule")
                    .expect("linked feedback rule exists");
                assert_eq!(
                    rule.fields["finding_ids"],
                    JsonValue::Array(vec![text(finding["id"].as_str().unwrap())])
                );
                assert_eq!(
                    rule.fields["event_ids"],
                    JsonValue::Array(vec![text(event_id)])
                );
            }
        }
    }
}

#[test]
fn self_opt_root_cause_classes_production_characterization() {
    let tasks = [
        "task_52000000000000000000000000000001",
        "task_52000000000000000000000000000002",
        "task_52000000000000000000000000000003",
    ];
    let bodies = [
        r#"[
  {"class":"test-weak","severity":"blocking","fault":"brief","evidence":"first evidence","text":"first finding"},
  {"class":"edge-case","severity":"blocking","fault":"brief","evidence":"second evidence","text":"second finding"},
  {"class":"test-weak","severity":"blocking","fault":"brief","evidence":"third evidence","text":"third finding"}
]"#,
        "[]",
        r#"[
  {"class":"mystery-class","severity":"blocking","fault":"brief","evidence":"mystery evidence","text":"mystery finding"}
]"#,
    ];
    let fx = fresh_fixture(&tasks);
    let handlers = wefton::n01_commands::handlers();
    let (_, handler) = handlers
        .iter()
        .find(|(group, _)| *group == "review")
        .expect("production review handler is registered");
    let context = context_for(&fx.dir);
    for (index, task) in tasks.iter().copied().enumerate() {
        let request_id = assign_request_id(handler, &context, task);
        let findings_path =
            write_findings(&fx.dir, &format!("classes-{index}.json"), bodies[index]);
        let signer = format!("agent:{REVIEWER}");
        let record_argv = vec![
            "review".to_string(),
            "record".to_string(),
            task.to_string(),
            "--project".to_string(),
            PROJECT.to_string(),
            "--actor".to_string(),
            signer.clone(),
            "--reviewer".to_string(),
            REVIEWER.to_string(),
            "--verdict".to_string(),
            "PASS".to_string(),
            "--request".to_string(),
            request_id.clone(),
            "--findings-file".to_string(),
            findings_path.clone(),
        ];
        let mut record_out = Vec::new();
        handler(&record_argv, &context, &mut record_out)
            .expect("production review record succeeds");
        let recorded: serde_json::Value =
            serde_json::from_slice(&record_out).expect("record prints JSON");
        let review_id = recorded["reviews"][0]["id"]
            .as_str()
            .expect("record returns the review id")
            .to_owned();
        let event = quality_event(&fx.store, &review_id, &request_id);
        match index {
            0 => assert_eq!(
                event["root_cause_classes"],
                serde_json::json!(["edge-case", "test-weak"]),
                "classes persist sorted and deduplicated"
            ),
            1 => assert_eq!(
                event["root_cause_classes"],
                serde_json::json!([]),
                "empty findings persist no classes"
            ),
            _ => {
                assert_eq!(
                    event["root_cause_classes"],
                    serde_json::json!(["other"]),
                    "unrecognized class derives other"
                );
                let findings = event["findings"]
                    .as_array()
                    .expect("persisted findings array");
                assert_eq!(findings.len(), 1);
                assert_eq!(findings[0]["root_cause_class"], "other");
                assert_eq!(
                    findings[0]["evidence_ref"], "mystery evidence\nclass: mystery-class",
                    "original class is preserved in evidence"
                );
                assert_eq!(
                    findings[0]["quote"], "mystery evidence\nclass: mystery-class",
                    "original class is preserved in the quote"
                );
            }
        }
    }
}

#[test]
fn self_opt_fault_production_characterization() {
    let matrix: &[(&[&str], &str)] = &[
        (&[], "none"),
        (&["none"], "none"),
        (&["brief"], "brief"),
        (&["brief", "none"], "brief"),
        (&["engineer"], "worker"),
        (&["engineer", "none"], "worker"),
        (&["unknown"], "unknown"),
        (&["brief", "unknown"], "unknown"),
        (&["engineer", "unknown"], "unknown"),
        (&["both"], "both"),
        (&["both", "unknown"], "both"),
        (&["brief", "engineer"], "both"),
        (&["brief", "engineer", "unknown"], "both"),
    ];
    let tasks: Vec<String> = (0..matrix.len())
        .map(|i| format!("task_53{i:02}0000000000000000000000000"))
        .collect();
    let refs: Vec<&str> = tasks.iter().map(String::as_str).collect();
    let fx = fresh_fixture(&refs);
    let handlers = wefton::n01_commands::handlers();
    let (_, handler) = handlers
        .iter()
        .find(|(group, _)| *group == "review")
        .expect("production review handler is registered");
    let context = context_for(&fx.dir);
    for (index, (faults, expected)) in matrix.iter().enumerate() {
        let task = refs[index];
        let request_id = assign_request_id(handler, &context, task);
        let items: Vec<String> = faults
            .iter()
            .enumerate()
            .map(|(k, fault)| {
                format!(
                    "{{\"class\":\"test-weak\",\"severity\":\"blocking\",\"fault\":\"{fault}\",\"evidence\":\"evidence {index}-{k}\",\"text\":\"finding {index}-{k}\"}}"
                )
            })
            .collect();
        let findings_path = write_findings(
            &fx.dir,
            &format!("fault-{index}.json"),
            &format!("[{}]", items.join(",")),
        );
        let signer = format!("agent:{REVIEWER}");
        let record_argv = vec![
            "review".to_string(),
            "record".to_string(),
            task.to_string(),
            "--project".to_string(),
            PROJECT.to_string(),
            "--actor".to_string(),
            signer.clone(),
            "--reviewer".to_string(),
            REVIEWER.to_string(),
            "--verdict".to_string(),
            "PASS".to_string(),
            "--request".to_string(),
            request_id.clone(),
            "--findings-file".to_string(),
            findings_path.clone(),
        ];
        let mut record_out = Vec::new();
        handler(&record_argv, &context, &mut record_out)
            .expect("production review record succeeds");
        let recorded: serde_json::Value =
            serde_json::from_slice(&record_out).expect("record prints JSON");
        let review_id = recorded["reviews"][0]["id"]
            .as_str()
            .expect("record returns the review id")
            .to_owned();
        let event = quality_event(&fx.store, &review_id, &request_id);
        assert_eq!(
            event["fault"], *expected,
            "faults {faults:?} persist as {expected}"
        );
    }
}

#[test]
fn signed_review_findings_reach_optimizer_once() {
    let task = "task_51000000000000000000000000000003";
    let fx = fresh_fixture(&[task]);
    let handlers = wefton::n01_commands::handlers();
    let handler = |name: &str| handlers.iter().find(|(group, _)| *group == name).unwrap().1;
    let context = context_for(&fx.dir);
    let catalog:Vec<_>=["gpt-5.6-terra","gpt-5.6-sol"].into_iter().map(|model|serde_json::json!({
        "model":model,"runtime":"openai.codex","vendor":"openai","pool":"fixture","tier":1,"efforts":["low","high"]
    })).collect();
    let config = serde_json::json!({"baseline":{"model":"gpt-5.6-terra","effort":"high"},"catalog":catalog,
        "reviewer":"gpt-5.6-sol","researcher":"gpt-5.6-terra","dispatcher":"gpt-5.6-terra","stronger":"gpt-5.6-terra",
        "rubric":"fixed","limits":{"fixture":1000},"max_tokens":20});
    let file = write_findings(&fx.dir, "settings.json", &config.to_string());
    let optimize = |op: &str| {
        let mut out = Vec::new();
        let mut args = vec![
            "optimize",
            op,
            "--project",
            PROJECT,
            "--actor",
            "human:fixture",
        ];
        if op == "configure" {
            args.extend(["--file", &file]);
        }
        args.push("--json");
        let args: Vec<_> = args.into_iter().map(String::from).collect();
        handler("optimize")(&args, &context, &mut out).unwrap();
        serde_json::from_slice::<serde_json::Value>(&out).unwrap()
    };
    assert_eq!(optimize("configure")["reviews"], 0);
    let request = assign_request_id(&handler("review"), &context, task);
    let signer = format!("agent:{REVIEWER}");
    let args = [
        "review",
        "record",
        task,
        "--project",
        PROJECT,
        "--actor",
        &signer,
        "--reviewer",
        REVIEWER,
        "--verdict",
        "PASS",
        "--request",
        &request,
    ]
    .map(String::from);
    for _ in 0..2 {
        handler("review")(&args, &context, &mut Vec::new()).unwrap();
        let v = optimize("status");
        assert_eq!(v["reviews"], 1);
        assert_eq!(v["passes"], 1);
    }
}
