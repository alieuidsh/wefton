use super::*;

#[test]
fn replacing_a_copied_directory_with_a_file_is_refused() {
    let fixture = Fixture::new(&[("sub/file.txt", "content\n")]);
    open_copy_path(&fixture.copy.dir, "sub/file.txt");
    std::fs::remove_file(fixture.copy_file("sub/file.txt")).expect("remove file");
    std::fs::remove_dir(fixture.copy_file("sub")).expect("remove directory");
    fixture.edit("sub", b"replacement\n");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert_refused(&fixture, &outcome, PatchRefusal::NewFile, "new_file");
}

#[test]
fn unsupported_mode_allows_repaired_and_untouched_passes() {
    set_mode_unsupported(true);
    let (fixture, edited) = a1_fixture();
    let outcome = fixture.record(Verdict::Pass, false).expect("record repair");
    let review = fixture.review();
    assert_eq!(review.get("outcome"), Some(&s("pass_with_repair")));
    let repair = object(review.get("repair"));
    assert_eq!(repair.get("changedLines"), Some(&n(6)));
    assert_eq!(repair.get("filesChanged"), Some(&n(1)));
    let diff_sha = text_of(&repair, "diffSha256");
    assert_eq!(diff_sha, sha(text_of(&repair, "diff").as_bytes()));
    let file = file_entry(&repair, "a.txt");
    assert_eq!(
        text_of(&file, "beforeSha256"),
        sha(&std::fs::read(fixture.work.join("a.txt")).expect("base"))
    );
    assert_eq!(text_of(&file, "afterSha256"), sha(edited.as_bytes()));
    assert_eq!(
        object(review.get("artifact")).get("repairDiffSha256"),
        Some(&s(&diff_sha))
    );
    assert_eq!(
        outcome.patch_return,
        PatchReturnOutcome::Returned {
            artifact_ref: REVIEW_ID.to_string(),
            diff_sha256: diff_sha,
        }
    );
    assert!(!fixture.copy.root_dir.exists());
    let plain = Fixture::new(&[("a.txt", "a\n")]);
    let outcome = plain.record(Verdict::Pass, false).expect("record plain");
    assert_eq!(plain.review().get("outcome"), Some(&s("pass")));
    assert!(!plain.review().contains_key("repair"));
    assert_eq!(
        outcome.patch_return,
        PatchReturnOutcome::NoDiff(PatchSkip::Pass)
    );
    assert!(!plain.copy.root_dir.exists());
    set_mode_unsupported(false);
}

#[test]
fn unsupported_mode_after_copy_creation_is_ignored() {
    let (fixture, _) = a1_fixture();
    set_mode_unsupported(true);
    let outcome = fixture.record(Verdict::Pass, false).expect("record repair");
    assert!(matches!(
        outcome.patch_return,
        PatchReturnOutcome::Returned { .. }
    ));
    assert_eq!(
        fixture.review().get("outcome"),
        Some(&s("pass_with_repair"))
    );
    set_mode_unsupported(false);
}

#[test]
fn file_grown_past_copy_cap_is_refused_as_bytes() {
    let fixture = Fixture::new(&[("a.txt", "a\n")]);
    open_copy_path(&fixture.copy.dir, "a.txt");
    std::fs::OpenOptions::new()
        .write(true)
        .open(fixture.copy_file("a.txt"))
        .expect("open copy")
        .set_len(64 * 1024 * 1024 + 1)
        .expect("grow copy");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert_refused(&fixture, &outcome, PatchRefusal::Bytes, "bytes");
}

#[cfg(target_os = "linux")]
#[test]
fn oversized_repair_is_refused_without_reading_the_whole_file() {
    const CHILD: &str = "WEFTON_REPAIR_READ_BOUND_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "u_pm1_repair::edges::oversized_repair_is_refused_without_reading_the_whole_file",
                "--exact",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .expect("run in its own process");
        assert!(status.success(), "isolated test failed");
        return;
    }
    let read_bytes = || {
        std::fs::read_to_string("/proc/self/io")
            .expect("own I/O counters")
            .lines()
            .find_map(|line| line.strip_prefix("rchar: "))
            .expect("read counter")
            .parse::<u64>()
            .expect("counter")
    };
    let fixture = Fixture::new(&[("a.txt", "a\n")]);
    open_copy_path(&fixture.copy.dir, "a.txt");
    std::fs::OpenOptions::new()
        .write(true)
        .open(fixture.copy_file("a.txt"))
        .expect("open copy")
        .set_len(64 * 1024 * 1024 + 1)
        .expect("grow copy");
    let before = read_bytes();
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    let read = read_bytes().saturating_sub(before);
    assert_refused(&fixture, &outcome, PatchRefusal::Bytes, "bytes");
    assert!(
        read < 8 * 1024 * 1024,
        "read {read} bytes from an oversized repair"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn oversized_repair_in_large_copy_does_not_read_the_whole_file() {
    const CHILD: &str = "WEFTON_LARGE_COPY_READ_BOUND_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "u_pm1_repair::edges::oversized_repair_in_large_copy_does_not_read_the_whole_file",
                "--exact",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .expect("run in its own process");
        assert!(status.success(), "isolated test failed");
        return;
    }
    let read_bytes = || {
        std::fs::read_to_string("/proc/self/io")
            .expect("own I/O counters")
            .lines()
            .find_map(|line| line.strip_prefix("rchar: "))
            .expect("read counter")
            .parse::<u64>()
            .expect("counter")
    };
    let (fixture, _) = big_fixture(4100);
    open_copy_path(&fixture.copy.dir, "f00042.txt");
    std::fs::OpenOptions::new()
        .write(true)
        .open(fixture.copy_file("f00042.txt"))
        .expect("open copy")
        .set_len(64 * 1024 * 1024 + 1)
        .expect("grow copy");
    let before = read_bytes();
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    let read = read_bytes().saturating_sub(before);
    assert_refused(&fixture, &outcome, PatchRefusal::Bytes, "bytes");
    assert!(
        read < 16 * 1024 * 1024,
        "read {read} bytes from an oversized repair"
    );
}

#[test]
fn unchanged_large_file_does_not_block_a_small_repair() {
    let large = "x".repeat(2 * 1024 * 1024);
    let state = make_state();
    seed_task(&state, "rev");
    seed_request(&state);
    let (base, data, work) = setup_tree(&[("large.txt", &large), ("a.txt", "a\n")]);
    let request = mkreq(&data, &work, "tmp_copy", "rev", 1, 4 * 1024 * 1024);
    let copy = wefton_review::review_copy::create_review_copy(&copies_of(&state), &request)
        .expect("large copy");
    attach(&state, "tmp_copy", &copy);
    let attached = task_record(&state, "tmp_copy")
        .fields
        .get("reviewCopy")
        .cloned()
        .expect("attached copy");
    state
        .store
        .update("tasks", TASK, None, &mut |current| {
            current.fields.insert("reviewCopy".into(), attached.clone());
            Ok(Some(current.clone()))
        })
        .expect("attach copy");
    let fixture = Fixture {
        _base: base,
        state,
        data,
        work,
        copy,
    };
    fixture.edit("a.txt", b"fixed\n");
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert!(matches!(
        outcome.patch_return,
        PatchReturnOutcome::Returned { .. }
    ));
}

#[test]
fn changed_file_over_one_mib_is_refused_as_bytes() {
    let fixture = Fixture::new(&[("a.txt", "a\n")]);
    fixture.edit("a.txt", &vec![b'x'; 1024 * 1024 + 1]);
    let outcome = fixture.record(Verdict::Pass, false).expect("record");
    assert_refused(&fixture, &outcome, PatchRefusal::Bytes, "bytes");
}

#[test]
fn fail_unchanged_replay_retains_skip() {
    let fixture = Fixture::new(&[("a.txt", "a\n")]);
    let first = fixture.record(Verdict::Fail, false).expect("first");
    assert_eq!(
        first.patch_return,
        PatchReturnOutcome::NoDiff(PatchSkip::Unchanged)
    );
    let replay = fixture.record(Verdict::Fail, false).expect("replay");
    assert_eq!(replay.patch_return, first.patch_return);
}

#[test]
fn preview_skips_read_only_and_non_owner() {
    let (fixture, _) = a1_fixture();
    let mut review = wefton_review::review_record::StoredReview {
        id: "r".into(),
        reviewer_agent_id: "rev".into(),
        verdict: Verdict::Pass,
        summary: None,
        artifact: None,
        report_revision: 1,
        at: std::time::SystemTime::UNIX_EPOCH,
        checks: vec![],
        read_only_review: true,
    };
    let export = |review: &_| {
        wefton_review::review_record::export_returned_patch(&fixture.recorder(), TASK, review)
            .expect("export")
    };
    assert_eq!(
        export(&review),
        PatchReturnOutcome::NoDiff(PatchSkip::ReadOnly)
    );
    review.read_only_review = false;
    review.reviewer_agent_id = "other".into();
    assert_eq!(
        export(&review),
        PatchReturnOutcome::NoDiff(PatchSkip::NoCopy)
    );
}

#[test]
fn fail_infrastructure_replay_retains_outcome() {
    let (fixture, _) = a1_fixture();
    rm(&fixture.work);
    let first = fixture.record(Verdict::Fail, false).expect("first");
    assert!(matches!(
        first.patch_return,
        PatchReturnOutcome::Infrastructure(_)
    ));
    let replay = fixture.record(Verdict::Fail, false).expect("replay");
    assert_eq!(replay.patch_return, first.patch_return);
}

#[test]
fn fail_cleanup_error_replay_keeps_first_outcome() {
    let fixture = Fixture::new(&[("a.txt", "a\n")]);
    fail_audit(&fixture.state);
    let first = fixture.record(Verdict::Fail, false).expect("first");
    assert!(matches!(
        first.patch_return,
        PatchReturnOutcome::Infrastructure(_)
    ));
    restore_audit(&fixture.state);
    let replay = fixture.record(Verdict::Fail, false).expect("replay");
    assert_eq!(replay.patch_return, first.patch_return);
}
