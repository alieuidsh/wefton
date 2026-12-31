use super::*;

#[test]
fn review_parts_incomplete_fails_closed() {
    // A one-entry manifest never falls through to
    // single-review settlement. The first record fails closed until the
    // complete set is persisted.
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    let store = project_store(dir);
    let first = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let first_request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let output = record_part(dir, TASK_PASS, REVIEWER_A, "PASS", &first_request, "early");
    assert!(
        !output.status.success(),
        "one-entry manifest must not publish a final review"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("review_parts_incomplete"),
        "fails closed with incomplete reason: {stderr}"
    );
    assert!(
        stderr.contains("incomplete") && stderr.contains("不完整"),
        "incomplete error is bilingual: {stderr}"
    );
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(
        !has_published_review(&task),
        "no final review from an incomplete set"
    );
    // Completing the set unblocks settlement.
    let second = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let second_request = second["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let pending = record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        &first_request,
        "docs ok",
    );
    assert_eq!(pending["reason"], "review_parts_pending");
    let done = record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_B,
        "PASS",
        &second_request,
        "lib ok",
    );
    assert!(
        done.get("reason") != Some(&serde_json::Value::String("review_parts_pending".into())),
        "final part settles the set"
    );
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(
        has_published_review(&task),
        "complete set publishes a final review"
    );
}

#[test]
fn review_parts_mixed_verdicts_both_orders() {
    // The fix loop sees the consolidated verdict, not the
    // last part's. FAIL in any part consolidates to FAIL in both orders.
    for (task, first_verdict, second_verdict) in
        [(TASK_PASS, "FAIL", "PASS"), (TASK_FAIL, "PASS", "FAIL")]
    {
        let root = temp_root();
        let dir = root.path();
        seed_reviewable_project(dir);
        let store = project_store(dir);
        let first = assign_part(dir, task, REVIEWER_A, "p1", "docs");
        let first_request = first["review_request"]["message_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let second = assign_part(dir, task, REVIEWER_B, "p2", "lib");
        let second_request = second["review_request"]["message_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let pending = record_part_ok(
            dir,
            task,
            REVIEWER_A,
            first_verdict,
            &first_request,
            "first part",
        );
        assert_eq!(pending["reason"], "review_parts_pending");
        let done = record_part_ok(
            dir,
            task,
            REVIEWER_B,
            second_verdict,
            &second_request,
            "second part",
        );
        assert!(
            done.get("reason") != Some(&serde_json::Value::String("review_parts_pending".into())),
            "final part settles the set"
        );
        let task_row = store.get("tasks", task).unwrap().unwrap();
        let reviews = task_row.fields.get("reviews").expect("final review");
        let JsonValue::Array(reviews) = reviews else {
            panic!("reviews must be an array: {reviews:?}");
        };
        assert_eq!(reviews.len(), 1);
        let JsonValue::Object(review) = &reviews[0] else {
            panic!("review must be an object: {:?}", reviews[0]);
        };
        assert_eq!(
            review.get("verdict"),
            Some(&text("FAIL")),
            "{first_verdict} then {second_verdict} consolidates to FAIL"
        );
        assert_ne!(
            task_row.fields.get("state"),
            Some(&text("DELIVERED")),
            "consolidated FAIL must not deliver"
        );
    }
}

#[test]
fn review_assign_invalid_part_no_effects() {
    // An invalid part or duplicate fails before changing
    // assignment state or queueing a run.
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    let store = project_store(dir);
    let before = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(unset(&before, "reviewerAgentId"));
    let runs_before = store.list("runs", &|_| true).unwrap().len();
    // Invalid part id (space and bang are not allowed).
    let output = run(
        dir,
        &[
            "review",
            "assign",
            TASK_PASS,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            REVIEWER_A,
            "--part",
            "bad part!",
            "--area",
            "docs",
        ],
    );
    assert!(!output.status.success(), "invalid part id must fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("review_part_invalid"),
        "invalid part reason: {stderr}"
    );
    assert!(
        stderr.contains("letters") && stderr.contains("僅可使用"),
        "invalid part error is bilingual: {stderr}"
    );
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(
        unset(&task, "reviewerAgentId"),
        "no assignment on invalid part"
    );
    assert!(
        !task.fields.contains_key("reviewParts"),
        "no manifest on invalid part"
    );
    assert_eq!(
        store.list("runs", &|_| true).unwrap().len(),
        runs_before,
        "no run queued on invalid part"
    );
    // Duplicate part id after one valid assignment also fails cleanly.
    let first = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    assert_eq!(first["reason"], "review_part_assigned");
    let runs_after_first = store.list("runs", &|_| true).unwrap().len();
    assert_eq!(runs_after_first, runs_before + 1);
    let output = run(
        dir,
        &[
            "review",
            "assign",
            TASK_PASS,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            REVIEWER_B,
            "--part",
            "p1",
            "--area",
            "lib",
        ],
    );
    assert!(!output.status.success(), "duplicate part id must fail");
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let reviewer = task
        .fields
        .get("reviewerAgentId")
        .and_then(|value| match value {
            JsonValue::String(value) => Some(value.as_str()),
            _ => None,
        })
        .unwrap_or_default();
    assert_eq!(reviewer, REVIEWER_A, "duplicate must not reassign");
    assert_eq!(
        store.list("runs", &|_| true).unwrap().len(),
        runs_after_first,
        "no run queued on duplicate part"
    );
}

#[test]
fn review_parts_corrupt_copy_blocks_settlement() {
    // A broken copy cannot supply evidence for its part.
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    let store = project_store(dir);
    let first = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let first_request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let second = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let second_request = second["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    // Corrupt the first part copy so its parse fails at settlement.
    store
        .update("tasks", TASK_PASS, None, &mut |row| {
            if let Some(JsonValue::Object(parts)) = row.fields.get_mut("reviewParts")
                && let Some(JsonValue::Object(entry)) = parts.get_mut("p1")
            {
                entry.insert("copy".into(), JsonValue::String("bad-copy".into()));
            }
            Ok(None)
        })
        .unwrap();
    let bad = record_part(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        &first_request,
        "docs ok",
    );
    assert!(!bad.status.success());
    let pending = record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_B,
        "PASS",
        &second_request,
        "lib ok",
    );
    assert_eq!(pending["reason"], "review_parts_pending");
}
