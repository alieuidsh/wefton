#[test]
fn missing_manifest_is_refused_as_incomplete() {
    let (fixture, _) = a1_fixture();
    std::fs::remove_file(fixture.copy.root_dir.join("base-manifest.json")).expect("manifest");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert_refused(&fixture, &outcome, PatchRefusal::Incomplete, "incomplete");
}

#[test]
fn export_failure_keeps_the_verdict_and_removes_the_copy() {
    let (fixture, _) = a1_fixture();
    rm(&fixture.work);
    let outcome = fixture.record(Verdict::Pass, false).expect("verdict kept");
    assert!(matches!(
        outcome.patch_return,
        PatchReturnOutcome::Infrastructure(_)
    ));
    let review = fixture.review();
    assert_eq!(review.get("verdict"), Some(&s("PASS")));
    assert_eq!(review.get("repairRefused"), Some(&s("infrastructure")));
    assert_eq!(review.get("outcome"), Some(&s("pass_repair_refused")));
    assert!(!review.contains_key("repair"));
    assert!(
        !fixture.copy.root_dir.exists(),
        "copy removed on export failure"
    );
}

#[test]
fn base_manifest_lists_the_copied_files_outside_the_copy() {
    let fixture = Fixture::new(&[("a.txt", "a\n"), ("dir/b.txt", "b\n")]);
    let manifest = std::fs::read_to_string(fixture.copy.root_dir.join("base-manifest.json"))
        .expect("manifest beside the copy");
    assert!(manifest.contains("\"path\":\"a.txt\""));
    assert!(manifest.contains("\"path\":\"dir/b.txt\""));
    assert!(manifest.contains(&format!("\"sha256\":\"{}\"", sha(b"b\n"))));
    assert!(manifest.contains("\"truncated\":false"));
    assert!(!fixture.copy.dir.join("base-manifest.json").exists());
    assert!(
        !Path::new(&fixture.copy.tmp_dir)
            .join("base-manifest.json")
            .exists()
    );
}

#[test]
fn nested_repair_paths_are_relative() {
    let fixture = Fixture::new(&[("dir/sub/b.txt", "b\n")]);
    fixture.edit("dir/sub/b.txt", b"fixed\n");
    fixture.record(Verdict::Pass, false).expect("record");
    let repair = object(fixture.review().get("repair"));
    let diff = text_of(&repair, "diff");
    assert!(diff.starts_with("--- a/dir/sub/b.txt\n+++ b/dir/sub/b.txt\n"));
    assert!(!diff.contains(".."));
    assert!(!diff.contains(&fixture.work.to_string_lossy().into_owned()));
}

#[cfg(target_os = "linux")]
#[test]
fn repair_of_linux_backslash_filename_can_be_applied() {
    let name = "back\\slash.txt";
    let fixture = Fixture::new(&[(name, "before\n")]);
    fixture.edit(name, b"after\n");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert!(matches!(
        outcome.patch_return,
        PatchReturnOutcome::Returned { .. }
    ));
    let repair = object(fixture.review().get("repair"));
    let diff = text_of(&repair, "diff");
    use std::io::Write;
    let mut git = std::process::Command::new("git")
        .args(["apply", "--check", "-"])
        .current_dir(&fixture.work)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("git apply");
    git.stdin
        .take()
        .unwrap()
        .write_all(diff.as_bytes())
        .expect("patch");
    assert!(git.wait().expect("git status").success());
}

#[cfg(unix)]
#[test]
fn changed_file_with_a_newline_name_is_refused() {
    let name = "a\nb.txt";
    let fixture = Fixture::new(&[(name, "a\n")]);
    fixture.edit(name, b"edited\n");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert_refused(
        &fixture,
        &outcome,
        PatchRefusal::PathInvalid,
        "path_invalid",
    );
}

#[cfg(unix)]
#[test]
fn changed_permissions_are_refused() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new(&[("a.txt", "a\n")]);
    std::fs::set_permissions(
        fixture.copy_file("a.txt"),
        std::fs::Permissions::from_mode(0o700),
    )
    .expect("chmod");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert_refused(&fixture, &outcome, PatchRefusal::Mode, "mode");
}

#[test]
fn altered_manifest_source_is_refused() {
    let (fixture, _) = a1_fixture();
    let path = fixture.copy.root_dir.join("base-manifest.json");
    let manifest = std::fs::read_to_string(&path).expect("manifest");
    let recorded = std::fs::canonicalize(&fixture.work)
        .expect("resolved worktree")
        .to_string_lossy()
        .into_owned();
    let modified = manifest.replace(&recorded.replace('\\', "\\\\"), "/tmp");
    assert_ne!(manifest, modified);
    open_copy_path(&fixture.copy.root_dir, "base-manifest.json");
    std::fs::write(path, modified).expect("write manifest");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert_refused(
        &fixture,
        &outcome,
        PatchRefusal::BaseMismatch,
        "base_mismatch",
    );
}

#[test]
fn separated_changes_in_one_hunk_count_addition_and_removal() {
    let fixture = Fixture::new(&[("a.txt", "a\nb\nc\nd\n")]);
    fixture.edit("a.txt", b"a\nc\nd\nx\n");
    fixture.record(Verdict::Pass, false).expect("record");
    let repair = object(fixture.review().get("repair"));
    assert_eq!(repair.get("changedLines"), Some(&n(2)));
}

#[test]
fn different_copy_owner_is_not_exported_or_removed() {
    let fixture = Fixture::new(&[("a.txt", "a\n")]);
    fixture.edit("a.txt", b"fixed\n");
    fixture
        .state
        .store
        .update("tasks", TASK, None, &mut |task| {
            if let Some(JsonValue::Object(copy)) = task.fields.get_mut("reviewCopy") {
                copy.insert("reviewerAgentId".into(), s("other"));
            }
            Ok(Some(task.clone()))
        })
        .expect("change copy owner");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert_eq!(
        outcome.patch_return,
        PatchReturnOutcome::NoDiff(PatchSkip::NoCopy)
    );
    assert!(!fixture.review().contains_key("repair"));
    assert!(fixture.copy.root_dir.exists());
}
