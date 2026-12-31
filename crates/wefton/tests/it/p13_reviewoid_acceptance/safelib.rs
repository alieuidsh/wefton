//! Review assignment through the installed command and its real copy binding.
use super::*;
use crate::harness::ext::run_command_timeout;
use std::fs;

fn assign(f: &Fixture) {
    success(&run_command_timeout(&mut f.assign(), Duration::from_secs(30)).unwrap());
}

fn files(f: &Fixture) -> (PathBuf, PathBuf) {
    let task = f.task();
    let JsonValue::Object(copy) = &task.fields["reviewCopy"] else {
        panic!("missing review copy");
    };
    (
        field_text(&copy["dir"]).into(),
        field_text(&copy["tmpDir"]).into(),
    )
}

#[test]
fn review_merge_checks_real_unicode_names_before_display() {
    let f = Fixture::new("REPORTED");
    let base = f.tip();
    git_fixture(&f.repo, &["checkout", "-b", "other"]);
    fs::write(f.repo.join("alpha"), "one").unwrap();
    f.advance(None);
    git_fixture(&f.repo, &["checkout", "-"]);
    fs::write(f.repo.join("beta"), "two").unwrap();
    f.advance(None);
    git_fixture(
        &f.repo,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "merge",
            "--no-ff",
            "--no-commit",
            "other",
        ],
    );
    fs::write(f.repo.join("會議紀錄.md"), "MERGE_FIXTURE\n").unwrap();
    fs::write(f.repo.join("公開.md"), "PUBLIC_CHANGE\n").unwrap();
    let tip = f.advance(Some("merged"));
    f.update([("base", text(&base)), ("tip", text(&tip))]);
    fs::write(f.root.join("red-list.txt"), "會議紀錄.md\n").unwrap();
    assign(&f);
    let task = f.task();
    let diff = field_text(&task.fields["diffText"]);
    assert!(!diff.contains("MERGE_FIXTURE"), "{diff}");
    assert!(diff.contains("PUBLIC_CHANGE"), "{diff}");
    assert_eq!(
        task.fields["reviewProtectedFiles"],
        JsonValue::Array(vec![text("會議紀錄.md")])
    );
    let patch = fs::read_to_string(files(&f).1.join("worker-review.diff")).unwrap();
    assert!(patch.contains("PUBLIC_CHANGE") && !patch.contains("MERGE_FIXTURE"));
}

fn queued(round: bool) -> Fixture {
    let f = Fixture::new("REPORTED");
    let base = f.tip();
    fs::write(f.repo.join("private.txt"), "PRIVATE_LINE\n").unwrap();
    let tip = f.advance(Some("public"));
    f.update([("base", text(&base)), ("tip", text(&tip))]);
    if round {
        insert(
            &f.project,
            "review-records",
            "review-old",
            object([
                ("verdict", text("FAIL")),
                ("summary", text("a finding")),
                ("reviewedOid", text(&base)),
            ]),
        );
        f.update([(
            "reviewHistory",
            JsonValue::Array(vec![object([("reviewId", text("review-old"))])]),
        )]);
    }
    assign(&f);
    if round {
        let message = f.project.get("messages", &f.review_id()).unwrap().unwrap();
        let JsonValue::Object(body) = &message.fields["body"] else {
            panic!("message body")
        };
        assert!(!field_text(&body["text"]).contains("PRIVATE_LINE"));
        assert!(
            fs::read_to_string(files(&f).1.join("round-review.diff"))
                .unwrap()
                .contains("PRIVATE_LINE")
        );
    }
    assert!(field_text(&f.task().fields["diffText"]).contains("PRIVATE_LINE"));
    fs::write(f.root.join("red-list.txt"), "private.txt\n").unwrap();
    f
}

#[test]
fn review_task_show_rebuilds_stale_leader_excerpt_without_reassigning() {
    let f = queued(false);
    let original = f.task();
    let show = || {
        let mut command = f.command(&[
            "task",
            "show",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--json",
        ]);
        let output = run_command_timeout(&mut command, Duration::from_secs(30)).unwrap();
        success(&output);
        String::from_utf8(output.stdout).unwrap()
    };
    let rendered = show();
    assert!(
        rendered.contains("+public") && !rendered.contains("PRIVATE_LINE"),
        "{rendered}"
    );
    assert_eq!(original.version, f.task().version);
    fs::write(f.root.join("red-list.txt"), [0xff]).unwrap();
    assert!(!show().contains("PRIVATE_LINE"));
}

#[test]
fn review_reassign_refreshes_pending_diff_and_copy_after_red_list_change() {
    let f = queued(false);
    let original = f.review_id();
    assign(&f);
    assert_eq!(original, f.review_id());
    let task = f.task();
    let diff = field_text(&task.fields["diffText"]);
    assert!(
        !diff.contains("PRIVATE_LINE") && diff.contains("+public"),
        "{diff}"
    );
    let (dir, scratch) = files(&f);
    assert!(!dir.join("private.txt").exists());
    let patch = fs::read_to_string(scratch.join("worker-review.diff")).unwrap();
    assert!(patch.contains("+public") && !patch.contains("PRIVATE_LINE"));
    let request = f.review_id();
    assign(&f);
    assert_eq!(request, f.review_id());
    fs::write(f.root.join("red-list.txt"), [0xff]).unwrap();
    let result = run_command_timeout(&mut f.assign(), Duration::from_secs(30)).unwrap();
    assert!(!result.status.success());
}

#[test]
fn review_scratch_cannot_restore_a_newly_private_patch() {
    let f = queued(true);
    let (dir, scratch) = files(&f);
    let patch = scratch.join("worker-review.diff");
    fs::remove_file(&patch).unwrap();
    let mut req = crate::role_boundary_acceptance::spawn_channel_request(
        &f.root, PROJECT, "reviewer", REVIEWER,
    );
    req.work.task_ids = vec![TASK.into()];
    req.work.turn_id = Some("turn-safelib".into());
    req.policy.review_roots = vec![dir.display().to_string(), scratch.display().to_string()];
    let services = f.composed();
    let state = services.state_inputs().unwrap().state.clone();
    let execution = services.execution_inputs().unwrap();
    let copies = wefton_review::review_copy::archive_copy::review_copies_with_git(
        state.clone(),
        PROJECT.into(),
        execution.clock.clone(),
        execution.git_run.clone(),
    );
    let result = wefton_review::review_copy::prepare_linux_review_scratch(
        &copies,
        &req,
        &f.review_id(),
        std::time::Instant::now() + Duration::from_secs(15),
    );
    assert!(!patch.exists(), "reset restored a private patch");
    let Err(error) = result else {
        panic!("stale copy admitted")
    };
    assert!(error.message.contains("red-list.txt"), "{error:?}");

    use wefton_review::review_copy::{prepare_review_copy_turn, require_prompt_policy};
    let request = f.review_id();
    assert!(require_prompt_policy(state.as_ref(), &f.task().fields).is_err());
    f.advance(Some("different after queue"));
    prepare_review_copy_turn(&copies, &req.work, &request, 1).unwrap();
    require_prompt_policy(state.as_ref(), &f.task().fields).unwrap();
    assert_eq!(request, f.review_id());
    let (fresh, tmp) = files(&f);
    assert_ne!(fresh, dir);
    assert!(!fresh.join("private.txt").exists());
    assert_eq!(
        fs::read_to_string(fresh.join("work.txt")).unwrap(),
        "public"
    );
    let task = f.task();
    let diff = field_text(&task.fields["diffText"]);
    assert!(diff.contains("+public") && !diff.contains("PRIVATE_LINE"));
    req.policy.review_roots = vec![fresh.display().to_string(), tmp.display().to_string()];
    let preview = wefton_review::review_copy::review_round_preview(&copies, &req.work, &request, 1)
        .unwrap()
        .unwrap();
    assert!(preview.contains("+public") && !preview.contains("PRIVATE_LINE"));
    let names = ["worker-review.diff", "round-review.diff"];
    for name in names {
        fs::remove_file(tmp.join(name)).unwrap();
    }
    let lock = wefton_review::review_copy::prepare_linux_review_scratch(
        &copies,
        &req,
        &request,
        std::time::Instant::now() + Duration::from_secs(15),
    )
    .unwrap();
    for name in names {
        let patch = fs::read_to_string(tmp.join(name)).unwrap();
        assert!(
            !patch.contains("PRIVATE_LINE") && patch.contains("+public"),
            "{patch}"
        );
    }
    drop(lock);
    req.work.turn_id = Some("turn-retry".into());
    fs::write(f.root.join("red-list.txt"), "work.txt\n").unwrap();
    prepare_review_copy_turn(&copies, &req.work, &request, 1).unwrap();
    let (retry, tmp) = files(&f);
    assert_ne!(fresh, retry);
    assert!(!retry.join("work.txt").exists());
    for name in names {
        let patch = fs::read_to_string(tmp.join(name)).unwrap();
        assert!(
            patch.contains("PRIVATE_LINE") && !patch.contains("+public"),
            "{patch}"
        );
    }
}

#[test]
fn review_base_instruction_copy_checks_red_list() {
    let f = Fixture::new("REPORTED");
    fs::write(f.repo.join("AGENTS.md"), "PRIVATE_INSTRUCTION\n").unwrap();
    fs::write(f.repo.join("CLAUDE.md"), "public base\n").unwrap();
    let base = f.advance(None);
    let tip = f.advance(Some("public"));
    f.update([("base", text(&base)), ("tip", text(&tip))]);
    fs::write(f.root.join("red-list.txt"), "AGENTS.md\n").unwrap();
    assign(&f);
    let (dir, _) = files(&f);
    assert!(!dir.join("AGENTS.md").exists());
    assert_eq!(
        fs::read_to_string(dir.join("CLAUDE.md")).unwrap(),
        "public base\n"
    );
}

#[test]
fn review_base_instruction_alias_checks_source_and_projected_name() {
    for denied in ["manual.md", "AGENTS.md"] {
        let f = Fixture::new("REPORTED");
        fs::write(f.repo.join("manual.md"), "PRIVATE_ALIAS\n").unwrap();
        std::os::unix::fs::symlink("manual.md", f.repo.join("AGENTS.md")).unwrap();
        let base = f.advance(None);
        fs::remove_file(f.repo.join("AGENTS.md")).unwrap();
        fs::remove_file(f.repo.join("manual.md")).unwrap();
        let tip = f.advance(Some("public"));
        f.update([("base", text(&base)), ("tip", text(&tip))]);
        fs::write(f.root.join("red-list.txt"), denied).unwrap();
        assign(&f);
        assert!(!files(&f).0.join("AGENTS.md").exists(), "denied {denied}");
    }
}
