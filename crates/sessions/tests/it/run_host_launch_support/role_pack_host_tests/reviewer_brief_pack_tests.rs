//! Git-backed reviewer and brief-file pack tests.
use super::*;

#[test]
fn reviewer_pack_changed_files_from_production_assignment() {
    let (repo, base, tip) = range_repo(&[
        &[("base.txt", "base\n")],
        &[("base.txt", "changed\n"), ("new.txt", "new\n")],
    ]);
    let (pack, body) = assigned_pack(&repo, Some(&base), Some(&tip), Arc::new(ShellGit));
    assert_eq!(
        changed_paths(&body),
        vec!["base.txt".to_string(), "new.txt".to_string()]
    );
    let changed = pack_field_lines(&pack, "changed_files");
    assert_eq!(changed, vec!["base.txt", "new.txt"], "{pack}");
}

#[test]
fn reviewer_pack_committed_change_clean_worktree_lists_file() {
    let (repo, base, tip) =
        range_repo(&[&[("base.txt", "base\n")], &[("file.txt", "committed\n")]]);
    assert_eq!(shell_git_output(&repo, &["status", "--porcelain"]), "");
    let (pack, body) = assigned_pack(&repo, Some(&base), Some(&tip), Arc::new(ShellGit));
    assert_eq!(changed_paths(&body), vec!["file.txt".to_string()]);
    let changed = pack_field_lines(&pack, "changed_files");
    assert_eq!(changed, vec!["file.txt"], "{pack}");
}

#[test]
fn reviewer_pack_multi_commit_range_lists_union() {
    let (repo, base, tip) = range_repo(&[
        &[("base.txt", "base\n")],
        &[("a.txt", "a\n")],
        &[("b.txt", "b\n"), ("base.txt", "changed\n")],
    ]);
    let (pack, body) = assigned_pack(&repo, Some(&base), Some(&tip), Arc::new(ShellGit));
    assert_eq!(
        changed_paths(&body),
        vec![
            "a.txt".to_string(),
            "b.txt".to_string(),
            "base.txt".to_string()
        ]
    );
    let changed = pack_field_lines(&pack, "changed_files");
    assert_eq!(changed, vec!["a.txt", "b.txt", "base.txt"], "{pack}");
}

#[test]
fn reviewer_pack_git_failure_renders_unknown() {
    let (repo, base, tip) =
        range_repo(&[&[("base.txt", "base\n")], &[("file.txt", "committed\n")]]);
    let (pack, body) = assigned_pack(&repo, Some(&base), Some(&tip), Arc::new(FailGit));
    match &body {
        JsonValue::Object(fields) => assert!(!fields.contains_key("changedFiles"), "{body:?}"),
        _ => panic!("envelope body is not an object"),
    }
    assert!(pack.contains("changed_files: unknown"), "{pack}");
}

fn seed_brief_files(rig: &Rig, spec_body: &[u8], other_body: &[u8]) {
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            if let Some(JsonValue::Object(body)) = row.fields.get_mut("body") {
                body.insert(
                    "text".into(),
                    JsonValue::String("Fix crates/spec-auth.md and crates/notes.md please".into()),
                );
            }
            Ok(None)
        })
        .unwrap();
    for (name, is_dir) in [
        ("/fixture/work/crates/spec-auth.md", false),
        ("/fixture/work/crates/notes.md", false),
    ] {
        rig.fs
            .probe_paths
            .lock()
            .unwrap()
            .insert(name.into(), is_dir);
    }
    rig.fs.files.lock().unwrap().insert(
        "/fixture/work/crates/spec-auth.md".into(),
        spec_body.to_vec(),
    );
    rig.fs
        .files
        .lock()
        .unwrap()
        .insert("/fixture/work/crates/notes.md".into(), other_body.to_vec());
}

#[test]
fn worker_spec_file_inlined_and_non_spec_brief_file_indexed() {
    let rig = rig();
    seed_brief_files(&rig, b"spec body text", b"notes body text");
    let text = run(&rig, "run1", true);
    assert!(!text.contains("pack error"), "{text}");
    assert!(text.contains("spec body text"), "{text}");
    assert!(
        text.contains("... truncated: 14/14 chars; rest at crates/spec-auth.md"),
        "{text}"
    );
    assert!(
        text.contains("crates/notes.md - related file, 15 bytes"),
        "{text}"
    );
    assert!(!text.contains("notes body text"), "{text}");
    assert!(!text.contains("related_files:"), "{text}");
}

#[test]
fn must_read_never_only_in_index_worker() {
    let rig = rig();
    seed_brief_files(&rig, b"worker spec words", b"other words here!");
    let text = run(&rig, "run1", true);
    assert!(text.contains("worker spec words"), "{text}");
    assert!(
        !text.contains("pack error: must-read spec missing inline"),
        "{text}"
    );
}

#[test]
fn must_read_never_only_in_index_reviewer() {
    let rig = review_rig();
    rig.state
        .project
        .update("tasks", "t1", None, &mut |row| {
            row.fields.insert(
                "diffText".into(),
                JsonValue::String("diff body words".into()),
            );
            Ok(None)
        })
        .unwrap();
    let text = run(&rig, "run1", false);
    assert!(text.contains("diff body words"), "{text}");
    assert!(!text.contains("pack error"), "{text}");
}

#[test]
fn must_read_never_only_in_index_researcher() {
    let rig = rig();
    *rig.agents.role.lock().unwrap() = "researcher".into();
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields
                .insert("task_id".into(), JsonValue::String("t1".into()));
            Ok(None)
        })
        .unwrap();
    let text = run(&rig, "run1", false);
    assert!(text.contains("Context pack (role: researcher)"), "{text}");
    assert!(text.ends_with("assembled prompt"), "{text}");
    assert!(!text.contains("pack error"), "{text}");
}

#[test]
fn must_read_never_only_in_index_dispatcher() {
    let rig = rig();
    *rig.agents.role.lock().unwrap() = "dispatcher".into();
    let text = run(&rig, "run1", false);
    assert!(text.contains("Context pack (role: dispatcher)"), "{text}");
    assert!(text.ends_with("assembled prompt"), "{text}");
    assert!(!text.contains("pack error"), "{text}");
}

#[test]
fn reviewer_first_round_has_no_previous_verdict() {
    let rig = review_rig();
    let text = run(&rig, "run1", false);
    assert!(!text.contains("previous_verdict"), "{text}");
    assert!(text.contains("diff: No task patch was supplied"), "{text}");
}

#[test]
fn reviewer_rework_round_inlines_previous_verdict() {
    let rig = review_rig();
    rig.state
        .project
        .update("tasks", "t1", None, &mut |row| {
            row.fields.insert(
                "lastReworkFindings".into(),
                JsonValue::String("verdict repair words".into()),
            );
            Ok(None)
        })
        .unwrap();
    let text = run(&rig, "run1", false);
    assert!(
        text.contains("previous_verdict: verdict repair words"),
        "{text}"
    );
    assert!(!text.contains("pack error"), "{text}");
}

#[test]
fn advisory_reviewer_pack_omits_previous_verdict() {
    let rig = review_rig();
    rig.state
        .project
        .update("tasks", "t1", None, &mut |row| {
            row.fields.insert(
                "second_look_of".into(),
                JsonValue::String("original".into()),
            );
            row.fields.insert(
                "lastReworkFindings".into(),
                JsonValue::String("prior secret finding".into()),
            );
            Ok(None)
        })
        .unwrap();
    let text = run(&rig, "run1", false);
    assert!(!text.contains("previous_verdict"), "{text}");
    assert!(!text.contains("prior secret finding"), "{text}");
    assert!(!text.contains("pack error"), "{text}");
}

#[test]
fn reviewer_diff_text_inlined_under_cap() {
    let rig = review_rig();
    // SR-PM-03: use a valid 1000-char inline cap whose truncation line fits the 8192 B first page.
    *rig.limits.lock().unwrap() = JsonValue::Object(
        [(
            "packs".into(),
            JsonValue::Object(
                [(
                    "inline_cap_chars".into(),
                    JsonValue::Number(JsonNumber::Unsigned(1000)),
                )]
                .into(),
            ),
        )]
        .into(),
    );
    rig.state
        .project
        .update("tasks", "t1", None, &mut |row| {
            row.fields
                .insert("diffText".into(), JsonValue::String("x".repeat(20000)));
            Ok(None)
        })
        .unwrap();
    seed_worker_diff_file(&rig, "x".repeat(20000).into_bytes());
    let text = run(&rig, "run1", false);
    assert!(
        text.contains("... truncated: 1000/20000 chars; rest at /tmp/worker-review.diff"),
        "{text}"
    );
    assert!(!text.contains(&"x".repeat(1001)), "{text}");
}

#[test]
fn reviewer_diff_absent_says_not_stored() {
    let rig = review_rig();
    let text = run(&rig, "run1", false);
    assert!(text.contains("diff: No task patch was supplied"), "{text}");
}

#[test]
fn worker_pack_custom_inline_cap_from_policy() {
    let rig = rig();
    *rig.limits.lock().unwrap() = JsonValue::Object(
        [(
            "packs".into(),
            JsonValue::Object(
                [(
                    "inline_cap_chars".into(),
                    JsonValue::Number(JsonNumber::Unsigned(1000)),
                )]
                .into(),
            ),
        )]
        .into(),
    );
    seed_brief_files(&rig, "s".repeat(5000).as_bytes(), b"other");
    let text = run(&rig, "run1", true);
    assert!(
        text.contains("... truncated: 1000/5000 chars; rest at crates/spec-auth.md"),
        "{text}"
    );
}

#[test]
fn worker_pack_unreadable_brief_file_names_error_and_unknown_size() {
    let rig = rig();
    seed_brief_files(&rig, b"spec body text", b"notes body text");
    *rig.fs.acquire_error.lock().unwrap() =
        Some(wefton_foundation::core_error::ErrorCode::Unsupported);
    let text = run(&rig, "run1", true);
    assert!(text.contains("content unavailable (Unsupported)"), "{text}");
    assert!(
        text.contains("crates/notes.md - related file, size unknown"),
        "{text}"
    );
    assert!(!text.contains("spec body text"), "{text}");
    assert!(!text.contains("pack error"), "{text}");
}

#[test]
fn worker_pack_invalid_packs_policy_lines_use_defaults() {
    let rig = rig();
    *rig.limits.lock().unwrap() = JsonValue::Object(
        [(
            "packs".into(),
            JsonValue::Object(
                [
                    ("inline_cap_chars".into(), JsonValue::String("huge".into())),
                    (
                        "pack_ceiling_bytes".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                ]
                .into(),
            ),
        )]
        .into(),
    );
    seed_brief_files(&rig, "s".repeat(9000).as_bytes(), b"other");
    let text = run(&rig, "run1", true);
    assert!(!text.contains("PACK_PAGE_TRUNCATED"), "{text}");
    assert!(
        text.contains("inline cap: invalid policy value, using 8000"),
        "{text}"
    );
    assert!(
        text.contains("pack ceiling: invalid policy value, using 49152"),
        "{text}"
    );
    assert!(
        text.contains("... truncated: 8000/9000 chars; rest at crates/spec-auth.md"),
        "{text}"
    );
    assert!(text.contains(&"s".repeat(1000)), "{text}");
    assert!(!text.contains(&"s".repeat(8001)), "{text}");
}

#[test]
fn reviewer_quoted_truncation_markers_do_not_require_a_prompt_file() {
    let rig = review_rig();
    let quoted = format!(
        "{}9 bytes) x: rest at rest not stored",
        wefton_session_rules::role_context::CEILING_MARKER_PREFIX
    );
    rig.state
        .project
        .update("tasks", "t1", None, &mut |row| {
            row.fields
                .insert("summary".into(), JsonValue::String(quoted.clone()));
            Ok(None)
        })
        .unwrap();
    let sent = run(&rig, "run1", false);
    assert!(sent.contains(&quoted), "{sent}");
    assert!(
        rig.state
            .project
            .get("prompt-files", "a1")
            .unwrap()
            .is_none()
    );
}
