//! A review that waits for a seat, through the program: what is kept when a
//! hand assignment is refused, when the wish ends, and what is said.

use super::*;
use wefton_plugins::registry::n01_runtime_ready::{ReadyRuntime, mark_ready};

/// The two-area project with the diversity `policy`, one reviewer seat (of the
/// author's vendor), and another vendor's runtime set up without a seat.
fn one_seat_project(dir: &Path, policy: &str) {
    seed_reviewable_project(dir);
    bind(dir)
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                JsonValue::Object(
                    [(
                        "review".into(),
                        JsonValue::Object([("diversity".into(), text(policy))].into()),
                    )]
                    .into(),
                ),
            );
            Ok(None)
        })
        .unwrap();
    edit(dir, "agents", REVIEWER_B, "status", text("RETIRED"));
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(dir).unwrap();
    let id = "xai.grok";
    let manifest = wefton_plugin_rules::manifest::parse_manifest_text(
        &format!(
            r#"{{"apiVersion":"wefton.dev/v1alpha1","kind":"AgentRuntimePlugin","metadata":{{"id":"{id}"}},"spec":{{"transport":{{"driver":"native-rpc"}}}}}}"#
        ),
        wefton_plugin_rules::manifest::ManifestFormat::Json,
    )
    .unwrap();
    mark_ready(
        &fs,
        &ReadyRuntime {
            id,
            plugin_version: "1.0.0",
            binary_path: "/opt/fixture/bin/cli",
            digest: "digest",
            manifest: &manifest,
            actor: "human:tester",
            tested_at: std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
            data_dir_identity: "fixture",
            schema_hash: None,
            source_path: None,
            outside_sandbox: true,
        },
    )
    .unwrap();
}

fn edit(dir: &Path, collection: &str, id: &str, field: &str, value: JsonValue) {
    project_store(dir)
        .update(collection, id, None, &mut |row| {
            row.fields.insert(field.into(), value.clone());
            Ok(None)
        })
        .unwrap();
}

fn task_of(dir: &Path, id: &str) -> StoredRecord {
    project_store(dir).get("tasks", id).unwrap().unwrap()
}

fn assign(dir: &Path, more: &[&str]) -> (bool, String) {
    let mut args = vec![
        "review",
        "assign",
        TASK_PASS,
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
    ];
    args.extend(more);
    let out = run(dir, &args);
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn round(dir: &Path) {
    let out = successful(
        dir,
        &[
            "runner",
            "run",
            "--once",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ],
    );
    eprintln!("{}", String::from_utf8_lossy(&out.stderr));
}

/// The choice tells one task's wait drew, whichever way found it: the
/// manual refusal and the automatic review share one key per (report,
/// kind, vendor), so exactly one lands, whatever its words.
fn told(dir: &Path, task: &str) -> Vec<String> {
    let prefix = format!("review-choice:{task}:");
    project_store(dir)
        .list("messages", &|row| row.id.starts_with(&prefix))
        .unwrap()
        .iter()
        .map(|row| format!("{:?}", row.fields.get("body")))
        .collect()
}

#[test]
fn a_refused_part_keeps_only_the_wish_and_is_assigned_as_that_part() {
    let root = temp_root();
    let dir = root.path();
    one_seat_project(dir, "auto");
    let (ok, why) = assign(
        dir,
        &["--reviewer", REVIEWER_A, "--part", "p1", "--area", "docs"],
    );
    assert!(!ok && why.contains("waits"), "{why}");
    let task = task_of(dir, TASK_PASS);
    assert!(task.fields.contains_key("reviewSeatWait"), "{why}");
    assert!(
        unset(&task, "reviewParts"),
        "a refusal reserved the part: {:?}",
        task.fields.get("reviewParts")
    );
    edit(dir, "agents", REVIEWER_B, "status", text("IDLE"));
    round(dir);
    let task = task_of(dir, TASK_PASS);
    let part = match task.fields.get("reviewParts") {
        Some(JsonValue::Object(parts)) => parts.get("p1"),
        _ => None,
    };
    assert!(
        matches!(part, Some(JsonValue::Object(entry))
            if entry.get("reviewer") == Some(&text(REVIEWER_B))),
        "the part went to the seat that appeared: {:?}",
        task.fields
    );
    assert_eq!(
        part_state(&project_store(dir), TASK_PASS, "p1").as_deref(),
        Some("queued"),
        "{:?}",
        task_of(dir, TASK_PASS).fields
    );
}

#[test]
fn a_wait_is_heard_once_whichever_way_finds_it() {
    let root = temp_root();
    let dir = root.path();
    one_seat_project(dir, "auto");
    let (ok, why) = assign(dir, &["--reviewer", REVIEWER_A]);
    assert!(!ok, "{why}");
    round(dir);
    // The same task, now found by the automatic review with no seat at all.
    edit(
        dir,
        "tasks",
        TASK_PASS,
        "reviewPlan",
        JsonValue::Object([("review".into(), text("full"))].into()),
    );
    edit(dir, "tasks", TASK_PASS, "dispatchedBy", text(LEADER));
    edit(dir, "tasks", TASK_PASS, "creator", text("human:operator"));
    edit(dir, "agents", REVIEWER_A, "status", text("RETIRED"));
    round(dir);
    round(dir);
    let heard = told(dir, TASK_PASS);
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert!(
        heard[0].contains("seat"),
        "the one tell names the missing seat: {heard:?}"
    );
}

#[test]
fn a_wish_of_an_earlier_report_starts_nothing() {
    let root = temp_root();
    let dir = root.path();
    one_seat_project(dir, "auto");
    let (ok, why) = assign(dir, &["--reviewer", REVIEWER_A]);
    assert!(!ok, "{why}");
    edit(
        dir,
        "tasks",
        TASK_PASS,
        "reportRevision",
        JsonValue::Number(JsonNumber::Unsigned(2)),
    );
    edit(dir, "agents", REVIEWER_B, "status", text("IDLE"));
    round(dir);
    let task = task_of(dir, TASK_PASS);
    assert!(unset(&task, "reviewRequestMessageId"), "{:?}", task.fields);
}

#[test]
fn a_task_that_leaves_reported_drops_the_wish() {
    let root = temp_root();
    let dir = root.path();
    one_seat_project(dir, "auto");
    let (ok, why) = assign(dir, &["--reviewer", REVIEWER_A]);
    assert!(!ok, "{why}");
    successful(
        dir,
        &[
            "task",
            "close",
            TASK_PASS,
            "--actor",
            "human:operator",
            "--waive-review",
            "not needed",
        ],
    );
    let task = task_of(dir, TASK_PASS);
    assert!(unset(&task, "reviewSeatWait"), "{:?}", task.fields);
}

#[test]
fn under_require_the_wait_says_what_to_do_and_doing_it_waits() {
    let root = temp_root();
    let dir = root.path();
    one_seat_project(dir, "require");
    let (ok, why) = assign(dir, &["--reviewer", REVIEWER_A]);
    // Another vendor works but has no seat (line 3): the wait names
    // the seat to make, with its command.
    assert!(!ok && why.contains("has no reviewer seat"), "{why}");
    assert!(why.contains("reviewer-xai"), "{why}");
    let (_, why) = assign(dir, &[]);
    assert!(
        task_of(dir, TASK_PASS)
            .fields
            .contains_key("reviewSeatWait"),
        "{why}"
    );
    edit(dir, "agents", REVIEWER_B, "status", text("IDLE"));
    round(dir);
    assert!(
        !unset(&task_of(dir, TASK_PASS), "reviewRequestMessageId"),
        "{why}"
    );
}
