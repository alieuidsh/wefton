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
fn unnamed_override_takes_a_free_seat_without_changing_project_policy() {
    for other in ["RETIRED", "BUSY", "IDLE"] {
        let root = temp_root();
        let dir = root.path();
        one_seat_project(dir, "require");
        edit(dir, "agents", REVIEWER_B, "status", text(other));
        let project = bind(dir).get("projects", PROJECT).unwrap().unwrap();
        let (ok, said) = assign(dir, &["--override-diversity"]);
        assert!(ok, "{other}: {said}");
        let task = task_of(dir, TASK_PASS);
        let cross = other == "IDLE";
        let reviewer = if cross { REVIEWER_B } else { REVIEWER_A };
        assert_eq!(task.fields["reviewerAgentId"], text(reviewer), "{other}");
        assert_eq!(
            task.fields["reviewDiversityOverride"],
            JsonValue::Bool(!cross)
        );
        assert!(unset(&task, "reviewSeatWait"));
        let JsonValue::String(request) = &task.fields["reviewRequestMessageId"] else {
            panic!("missing request")
        };
        record_part_ok(dir, TASK_PASS, reviewer, "PASS", request, "checked");
        assert_eq!(
            bind(dir).get("projects", PROJECT).unwrap().unwrap().fields["policy"],
            project.fields["policy"]
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn effort_warning_runs_for_the_assigned_reviewer_on_first_assignment_and_retry() {
    let root = temp_root();
    let dir = root.path();
    one_seat_project(dir, "off");
    edit(dir, "agents", REVIEWER_A, "effort", text("low"));
    let mut command = Vec::new();
    for _ in 0..2 {
        let (ok, said) = assign(dir, &["--reviewer", REVIEWER_A]);
        assert!(ok, "{said}");
        let start = said.find("wefton agent set-model ").expect(&said);
        let (fix, _) = said[start..].split_once(" (valid efforts").expect(&said);
        let words = printed_words(&fix.replace("<effort>", "high"));
        assert_eq!(words[3], REVIEWER_A, "{said}");
        assert!(words.windows(2).any(|w| w == ["--actor", "human:operator"]));
        assert!(
            words
                .windows(2)
                .any(|w| w == ["--data-dir", dir.to_str().unwrap()])
        );
        if !command.is_empty() {
            assert_eq!(command, words);
        }
        command = words;
    }
    let result = crate::harness::ext::run_command_timeout(
        crate::harness::ext::wefton_command().args(&command[1..]),
        std::time::Duration::from_secs(60),
    )
    .unwrap();
    assert!(result.status.success(), "{result:?}");
    let agent = project_store(dir)
        .get("agents", REVIEWER_A)
        .unwrap()
        .unwrap();
    assert_eq!(agent.fields["effort"], text("high"));
}

#[test]
fn override_of_a_queued_review_survives_retry_and_verdict() {
    let root = temp_root();
    let dir = root.path();
    one_seat_project(dir, "off");
    let (ok, why) = assign(dir, &["--reviewer", REVIEWER_A]);
    assert!(ok, "{why}");
    let before = task_of(dir, TASK_PASS);
    let JsonValue::String(request) = &before.fields["reviewRequestMessageId"] else {
        panic!("missing request")
    };
    bind(dir)
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                JsonValue::Object(
                    [(
                        "review".into(),
                        JsonValue::Object([("diversity".into(), text("require"))].into()),
                    )]
                    .into(),
                ),
            );
            Ok(None)
        })
        .unwrap();
    let refused = record_part(dir, TASK_PASS, REVIEWER_A, "PASS", request, "checked");
    assert!(!refused.status.success());
    assert!(refused.stderr_str().contains("review_diversity_unmet"));
    for _ in 0..2 {
        let (ok, why) = assign(dir, &["--reviewer", REVIEWER_A, "--override-diversity"]);
        assert!(ok, "{why}");
        let task = task_of(dir, TASK_PASS);
        assert_eq!(task.fields["reviewRequestMessageId"], text(request));
        assert_eq!(
            task.fields["reviewDiversityOverride"],
            JsonValue::Bool(true)
        );
        assert_eq!(
            task.fields["reviewSameVendorFallback"],
            JsonValue::Bool(false)
        );
        assert_eq!(task.fields["reviewCopy"], before.fields["reviewCopy"]);
    }
    assert_eq!(
        runs_for_task_reviewer(&project_store(dir), TASK_PASS, REVIEWER_A),
        1
    );
    record_part_ok(dir, TASK_PASS, REVIEWER_A, "PASS", request, "checked");
}

#[test]
fn unnamed_part_wait_keeps_the_requester_and_area_for_the_runner() {
    let root = temp_root();
    let dir = root.path();
    one_seat_project(dir, "auto");
    let out = run(
        dir,
        &[
            "review",
            "assign",
            TASK_PASS,
            "--project",
            PROJECT,
            "--actor",
            "human:Jo",
            "--part",
            "p1",
            "--area",
            "docs",
        ],
    );
    assert!(!out.status.success());
    let waiting = task_of(dir, TASK_PASS);
    let JsonValue::Object(wish) = &waiting.fields["reviewSeatWait"] else {
        panic!("missing wait")
    };
    assert_eq!(wish["actor"], text("human:Jo"));
    assert!(unset(&waiting, "reviewParts"));
    edit(dir, "agents", REVIEWER_B, "status", text("IDLE"));
    round(dir);
    let assigned = task_of(dir, TASK_PASS);
    let JsonValue::Object(parts) = &assigned.fields["reviewParts"] else {
        panic!("missing part")
    };
    let JsonValue::Object(part) = &parts["p1"] else {
        panic!("missing p1")
    };
    assert_eq!(part["area"], text("docs"));
    assert_eq!(part["reviewer"], text(REVIEWER_B));
    assert_eq!(part["state"], text("queued"));
    assert!(unset(&assigned, "reviewSeatWait"));
}

#[test]
fn invalid_parts_never_schedule_a_review_while_waiting_for_a_seat() {
    let root = temp_root();
    let dir = root.path();
    one_seat_project(dir, "auto");
    for flags in [
        &["--part", "p1"][..],
        &["--area", "docs"],
        &["--part", "p.1", "--area", "docs"],
        &["--part", "p1", "--area", "docs\nlib"],
    ] {
        let (ok, why) = assign(dir, flags);
        assert!(
            !ok && !why.contains("review_waits_for_other_vendor"),
            "{why}"
        );
        assert!(unset(&task_of(dir, TASK_PASS), "reviewSeatWait"));
    }
    assert!(told(dir, TASK_PASS).is_empty());
}

#[test]
fn missing_task_is_not_a_missing_reviewer() {
    let root = temp_root();
    let dir = root.path();
    one_seat_project(dir, "off");
    let out = run(
        dir,
        &[
            "review",
            "assign",
            "task_0000000000000000000000000000bb99",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            REVIEWER_A,
        ],
    );
    assert!(!out.status.success());
    let said = out.stderr_str();
    assert!(
        said.contains("review_task_scope") && !said.contains("no idle reviewer"),
        "{said}"
    );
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
    assert!(ok && why.contains("wefton agent spawn"), "{why}");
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
    assert!(ok, "{why}");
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
    assert!(ok, "{why}");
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
    assert!(ok, "{why}");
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
fn assign_before_report_refuses_without_claiming_a_seat_wait() {
    let root = temp_root();
    let dir = root.path();
    one_seat_project(dir, "require");
    edit(dir, "tasks", TASK_PASS, "state", text("ASSIGNED"));

    let (ok, why) = assign(dir, &[]);
    assert!(!ok, "{why}");
    assert!(why.contains("review waits for a seat"), "{why}");
    assert!(!why.contains("no idle reviewer"), "{why}");
    assert!(unset(&task_of(dir, TASK_PASS), "reviewSeatWait"));
    assert!(told(dir, TASK_PASS).is_empty());
}

#[test]
fn under_require_the_wait_says_what_to_do_and_doing_it_waits() {
    let root = temp_root();
    let dir = root.path();
    one_seat_project(dir, "require");
    let (ok, why) = assign(dir, &["--reviewer", REVIEWER_A]);
    // Another vendor works but has no seat (line 3): the wait names
    // the seat to make, with its command.
    assert!(ok && why.contains("has no reviewer seat"), "{why}");
    assert!(why.contains("reviewer-xai"), "{why}");
    assert!(!why.contains("error:"), "{why}");
    let commands: Vec<_> = why
        .split('`')
        .filter(|s| s.starts_with("wefton agent spawn "))
        .collect();
    assert_eq!(commands.len(), 2, "{why}");
    assert_eq!(commands[0], commands[1]);
    assert!(commands[0].contains("--runtime xai.grok --seat"), "{why}");
    let (ok, why) = assign(dir, &[]);
    assert!(
        ok && !why.contains("error:") && why.contains("reviewer-xai"),
        "{why}"
    );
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

#[test]
fn assign_retry_uses_the_actual_reviewer_for_effort_advice() {
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    for _ in 0..2 {
        let (ok, warning) = assign(dir, &["--reviewer", REVIEWER_A]);
        assert!(
            ok && warning.contains(&format!("wefton agent set-model {REVIEWER_A} --effort"))
                && warning.contains("--actor human:operator")
                && !warning.contains("the reviewer'"),
            "{warning}"
        );
    }
}
