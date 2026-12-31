//! A review assignment whose worker seat is a linked worktree of the recorded project
//! repository: the changed-files summary, the convergence part, the instruction files and
//! the archive copy all run against the linked seat.

use super::*;

fn git(work: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(work)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .expect("git");
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn texts(value: &JsonValue, key: &str, found: &mut Vec<String>) {
    match value {
        JsonValue::Object(fields) => {
            for (name, inner) in fields {
                match inner {
                    JsonValue::String(text) if name == key => found.push(text.clone()),
                    _ => texts(inner, key, found),
                }
            }
        }
        JsonValue::Array(rows) => rows.iter().for_each(|row| texts(row, key, found)),
        _ => {}
    }
}

/// The assign fixture with the worker seat as a linked worktree: the record names the main
/// repository, the worker's worktree is linked to it.
fn linked_fixture() -> Fixture {
    let (base, data, _plain) = setup_tree(&[]);
    let main = base.path().join("main");
    std::fs::create_dir(&main).expect("main dir");
    git(&main, &["init", "-b", "main"]);
    std::fs::write(main.join("a.txt"), "x\n").unwrap();
    std::fs::write(main.join("AGENTS.md"), "base rules\n").unwrap();
    git(&main, &["add", "-A"]);
    git(&main, &["commit", "-qm", "base"]);
    let linked = base.path().join("linked");
    git(
        &main,
        &["worktree", "add", linked.to_str().unwrap(), "-b", "seat"],
    );
    let fx = fixture_from_dirs(
        Some("off"),
        &[("rev-x", "openai")],
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
        Arc::new(wefton_process::worktree_git::GitRunAdapter),
        base,
        data,
        linked,
        Some("lead"),
    );
    // The record names the main repository; the seat verifies against it.
    let main = fx.work.parent().expect("fixture root").join("main");
    fx.ports
        .store
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert("repo".into(), s(&main.to_string_lossy()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    fx
}

#[test]
fn assign_on_a_linked_seat_reports_changed_files_converge_and_instructions() {
    let fx = linked_fixture();
    let base = git(&fx.work, &["rev-parse", "HEAD"]);
    std::fs::write(fx.work.join("b.txt"), "work\n").unwrap();
    git(&fx.work, &["add", "-A"]);
    git(&fx.work, &["commit", "-qm", "work"]);
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("base".into(), s(&base));
            Ok(Some(row.clone()))
        })
        .unwrap();

    assign(&fx, LEAD, "rev-x", false).expect("assigned on a linked seat");

    let updated = task(&fx);
    // The changed-files summary names the new file.
    let diff = match updated.fields.get("diffText") {
        Some(JsonValue::String(diff)) => diff.clone(),
        other => panic!("no diffText: {other:?}"),
    };
    assert!(diff.contains("b.txt"), "{diff}");
    // The instruction files were prepared for the assignment.
    assert_eq!(
        updated.fields.get("reviewInstructionsProtected"),
        Some(&JsonValue::Bool(true))
    );
    // The archive copy of the reviewed commit exists.
    let JsonValue::Object(copy) = &updated.fields["reviewCopy"] else {
        panic!("no reviewCopy")
    };
    let Some(JsonValue::String(dir)) = copy.get("dir") else {
        panic!("no copy dir")
    };
    assert!(Path::new(dir).is_dir(), "{dir}");
    // The request carries the convergence part.
    let mut found = false;
    for row in fx.ports.store.rows.lock().expect("rows").values() {
        let mut sent = Vec::new();
        texts(&JsonValue::Object(row.fields.clone()), "text", &mut sent);
        if sent.iter().any(|text| text.contains("converge")) {
            found = true;
        }
        if let Some(JsonValue::Object(body)) = row.fields.get("body")
            && body.contains_key("converge")
        {
            found = true;
        }
    }
    assert!(found, "no converge part in any message");
}

#[test]
fn partition_scope_on_a_linked_seat_completes() {
    use wefton_feature_ports::review::ReviewService;
    let fx = linked_fixture();
    let base = git(&fx.work, &["rev-parse", "HEAD"]);
    std::fs::write(fx.work.join("b.txt"), "work\n").unwrap();
    git(&fx.work, &["add", "-A"]);
    git(&fx.work, &["commit", "-qm", "work"]);
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("base".into(), s(&base));
            Ok(Some(row.clone()))
        })
        .unwrap();

    let scope = fx.coordinator.review_partition_scope(TASK, 4).unwrap();
    let JsonValue::Object(fields) = &scope else {
        panic!("no scope object: {scope:?}");
    };
    assert_eq!(
        fields.get("complete"),
        Some(&JsonValue::Bool(true)),
        "{scope:?}"
    );
}
