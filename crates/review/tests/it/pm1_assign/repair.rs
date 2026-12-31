use super::*;
use wefton_review::review_record::{PatchReturnOutcome, PatchSkip};

fn writable(fx: &Fixture, verdict: Verdict, read_only: bool) -> RecordRequest {
    let mut request = pass_by_rev_x();
    request.verdict = verdict;
    request.read_only_review = Some(read_only);
    request.checks = Some(vec![wefton_review_rules::review_directives::CheckLine {
        name: "unit".into(),
        exit_code: 0,
    }]);
    let _ = fx;
    request
}

fn review(fx: &Fixture) -> Fields {
    let JsonValue::Array(reviews) = field(&task(fx), "reviews") else {
        panic!("reviews")
    };
    let JsonValue::Object(row) = &reviews[0] else {
        panic!("review")
    };
    row.clone()
}

#[cfg(not(windows))]
fn next_history(fx: &Fixture) -> String {
    use wefton_review::review_assign::converge::{earlier, request_part};
    let task = task(fx);
    let history = earlier(|id| fx.ports.store.get("review-records", id), &task.fields)
        .expect("recorded history");
    request_part(
        history,
        &mut |_, _| Ok(Vec::new()),
        &JsonValue::Null,
        &task.fields,
        None,
        "0000000000000000000000000000000000000000",
        None,
    )
    .expect("next request")
    .text(None, None)
}

fn copy_dir(fx: &Fixture) -> PathBuf {
    let JsonValue::Object(copy) = field(&task(fx), "reviewCopy") else {
        panic!("copy")
    };
    let Some(JsonValue::String(dir)) = copy.get("dir") else {
        panic!("dir")
    };
    dir.into()
}

fn edit_copy_file(dir: &Path, name: &str, content: &str) {
    let mut current = dir.join(name);
    loop {
        if let Ok(meta) = std::fs::symlink_metadata(&current)
            && !meta.file_type().is_symlink()
        {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mut permissions = meta.permissions();
                permissions.set_mode(permissions.mode() | 0o200);
                let _ = std::fs::set_permissions(&current, permissions);
            }
            #[cfg(not(unix))]
            {
                let mut permissions = meta.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                let _ = std::fs::set_permissions(&current, permissions);
            }
        }
        if current == *dir {
            break;
        }
        let Some(parent) = current.parent() else {
            break;
        };
        if !parent.starts_with(dir) {
            break;
        }
        current = parent.to_path_buf();
    }
    std::fs::write(dir.join(name), content).expect("edit copy");
}

#[test]
fn malformed_copy_refuses_repair_and_attempts_cleanup() {
    for read_only in [false, true] {
        let fx = fixture(Some("off"), &[("rev-x", "openai")]);
        assign(&fx, LEAD, "rev-x", false).expect("assigned");
        let dir = copy_dir(&fx);
        fx.ports
            .store
            .update("tasks", TASK, None, &mut |row| {
                let Some(JsonValue::Object(copy)) = row.fields.get_mut("reviewCopy") else {
                    panic!("copy")
                };
                copy.remove("reviewerAgentId");
                Ok(Some(row.clone()))
            })
            .expect("malform copy");
        let result = record_review(&recorder(&fx), &writable(&fx, Verdict::Pass, read_only))
            .expect("record");
        assert!(matches!(
            result.patch_return,
            PatchReturnOutcome::Infrastructure(_)
        ));
        assert_eq!(review(&fx).get("repairRefused"), Some(&s("infrastructure")));
        assert_eq!(review(&fx).get("outcome"), Some(&s("pass_repair_refused")));
        assert!(!dir.exists(), "cleanup attempted and valid path removed");
    }
}

#[test]
fn signed_and_quality_event_bind_repair_digest() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    edit_copy_file(&copy_dir(&fx), "a.txt", "fixed");
    let result =
        record_review(&recorder(&fx), &writable(&fx, Verdict::Pass, false)).expect("record");
    let PatchReturnOutcome::Returned { diff_sha256, .. } = result.patch_return else {
        panic!("repair")
    };
    let reviews = fx
        .ports
        .store
        .list("review-records", &|_| true)
        .expect("reviews");
    let events = fx
        .ports
        .store
        .list("quality-events", &|_| true)
        .expect("events");
    for row in [&reviews[0], &events[0]] {
        let Some(JsonValue::Object(artifact)) = row.fields.get("artifact") else {
            panic!("bound artifact")
        };
        assert_eq!(artifact.get("repairDiffSha256"), Some(&s(&diff_sha256)));
    }
}

#[cfg(not(windows))]
#[test]
fn review_record_does_not_treat_reviewer_words_as_a_counted_pass() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    edit_copy_file(&copy_dir(&fx), "a.txt", "fixed");
    verdict(
        &fx,
        "rev-x",
        "PASS",
        "Counted as PASS with follow-ups is a phrase in my review\nCHECK unit: exit 0",
    )
    .expect("record through review coordinator");
    verdict(
        &fx,
        "rev-x",
        "PASS",
        "Counted as PASS with follow-ups is a phrase in my review\nCHECK unit: exit 0",
    )
    .expect("replay through review coordinator");
    assert_eq!(review(&fx).get("outcome"), Some(&s("pass_with_repair")));
    assert!(review(&fx).contains_key("repair"));
    assert!(next_history(&fx).contains("Round 1 (PASS):"));
}

#[cfg(not(windows))]
#[test]
fn later_fail_with_a_patch_keeps_the_verdict_and_original_summary() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    edit_copy_file(&copy_dir(&fx), "a.txt", "fixed");
    let JsonValue::String(request) = field(&task(&fx), "reviewRequestMessageId") else {
        panic!("missing review request");
    };
    fx.ports
        .store
        .update("messages", &request, None, &mut |row| {
            let Some(JsonValue::Object(body)) = row.fields.get_mut("body") else {
                panic!("missing request body");
            };
            body.insert(
                "converge".into(),
                obj(vec![
                    ("round", JsonValue::Number(JsonNumber::Unsigned(2))),
                    ("rule", s("serious")),
                    ("changed", obj(vec![])),
                ]),
            );
            Ok(Some(row.clone()))
        })
        .expect("set later review request");
    verdict(
        &fx,
        "rev-x",
        "FAIL",
        "Finding: a.txt:1 | should | what: follow up\nCHECK unit: exit 0",
    )
    .expect("record through review coordinator");
    verdict(
        &fx,
        "rev-x",
        "FAIL",
        "Finding: a.txt:1 | should | what: follow up\nCHECK unit: exit 0",
    )
    .expect("replay through review coordinator");
    assert_eq!(review(&fx).get("outcome"), Some(&s("fail")));
    assert_eq!(review(&fx).get("verdict"), Some(&s("FAIL")));
    assert_eq!(
        review(&fx).get("summary"),
        Some(&s(
            "Finding: a.txt:1 | should | what: follow up\nCHECK unit: exit 0"
        ))
    );
    assert!(next_history(&fx).contains("Round 1 (FAIL, sent back"));
}

#[test]
fn fail_skips_and_replay_are_stable() {
    for (read_only, expected) in [(false, PatchSkip::Unchanged), (true, PatchSkip::ReadOnly)] {
        let fx = fixture(Some("off"), &[("rev-x", "openai")]);
        assign(&fx, LEAD, "rev-x", false).expect("assigned");
        let request = writable(&fx, Verdict::Fail, read_only);
        let first = record_review(&recorder(&fx), &request).expect("first");
        assert_eq!(
            first.patch_return,
            PatchReturnOutcome::NoDiff(expected.clone())
        );
        let replay = record_review(&recorder(&fx), &request).expect("replay");
        assert_eq!(replay.patch_return, first.patch_return);
    }
}

#[test]
fn repaired_fail_replay_returns_same_patch() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    edit_copy_file(&copy_dir(&fx), "a.txt", "fixed");
    let request = writable(&fx, Verdict::Fail, false);
    let first = record_review(&recorder(&fx), &request).expect("first");
    assert!(matches!(
        first.patch_return,
        PatchReturnOutcome::Returned { .. }
    ));
    let replay = record_review(&recorder(&fx), &request).expect("replay");
    assert_eq!(replay.patch_return, first.patch_return);
}

#[test]
fn preview_delivery_skips_read_only_and_other_owner() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    edit_copy_file(&copy_dir(&fx), "a.txt", "fixed");
    let mut review = wefton_review::review_record::StoredReview {
        id: "r".into(),
        reviewer_agent_id: "rev-x".into(),
        verdict: Verdict::Pass,
        summary: None,
        artifact: None,
        report_revision: 1,
        at: std::time::SystemTime::UNIX_EPOCH,
        checks: vec![],
        read_only_review: true,
    };
    let export = |review: &_| {
        wefton_review::review_record::export_returned_patch(&recorder(&fx), TASK, review)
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
fn refused_fail_replay_returns_same_refusal() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    edit_copy_file(&copy_dir(&fx), "a.txt", &"long\n".repeat(100));
    let request = writable(&fx, Verdict::Fail, false);
    let first = record_review(&recorder(&fx), &request).expect("first");
    assert_eq!(
        first.patch_return,
        PatchReturnOutcome::Refused(wefton_review::review_record::PatchRefusal::Lines)
    );
    let replay = record_review(&recorder(&fx), &request).expect("replay");
    assert_eq!(replay.patch_return, first.patch_return);
}

#[test]
fn failed_export_on_fail_replays_the_same_error() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    edit_copy_file(&copy_dir(&fx), "a.txt", "fixed");
    rm(&fx.work);
    let request = writable(&fx, Verdict::Fail, false);
    let first = record_review(&recorder(&fx), &request).expect("first");
    assert!(matches!(
        first.patch_return,
        PatchReturnOutcome::Infrastructure(_)
    ));
    let replay = record_review(&recorder(&fx), &request).expect("replay");
    assert_eq!(replay.patch_return, first.patch_return);
}

#[test]
fn fail_cleanup_error_replay_keeps_first_outcome() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    review_copy_fakes::fail_audit(&fx.ports.base);
    let request = writable(&fx, Verdict::Fail, false);
    // The copy goes after the commit, so its error is read from then on.
    record_review(&recorder(&fx), &request).expect("record");
    review_copy_fakes::restore_audit(&fx.ports.base);
    let first = record_review(&recorder(&fx), &request).expect("first replay");
    assert!(matches!(
        first.patch_return,
        PatchReturnOutcome::Infrastructure(_)
    ));
    let replay = record_review(&recorder(&fx), &request).expect("replay");
    assert_eq!(replay.patch_return, first.patch_return);
}

#[test]
fn malformed_copy_cleanup_failure_can_be_retried_without_changing_outcome() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let copy = field(&task(&fx), "reviewCopy");
    let dir = copy_dir(&fx);
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            let Some(JsonValue::Object(copy)) = row.fields.get_mut("reviewCopy") else {
                panic!("copy")
            };
            let Some(JsonValue::Object(isolation)) = copy.get_mut("isolation") else {
                panic!("isolation")
            };
            isolation.insert("directories".into(), JsonValue::Array(vec![s("invalid")]));
            Ok(Some(row.clone()))
        })
        .expect("corrupt copy");
    let request = writable(&fx, Verdict::Pass, false);
    let first = record_review(&recorder(&fx), &request).expect("first");
    assert!(matches!(
        first.patch_return,
        PatchReturnOutcome::Infrastructure(_)
    ));
    assert_eq!(review(&fx).get("outcome"), Some(&s("pass_repair_refused")));
    assert!(dir.exists());
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("reviewCopy".into(), copy.clone());
            Ok(Some(row.clone()))
        })
        .expect("restore copy metadata");
    let replay = record_review(&recorder(&fx), &request).expect("replay");
    assert!(matches!(
        replay.patch_return,
        PatchReturnOutcome::Infrastructure(_)
    ));
    assert!(!dir.exists());
    let again = record_review(&recorder(&fx), &request).expect("second replay");
    assert_eq!(again.patch_return, replay.patch_return);
}
