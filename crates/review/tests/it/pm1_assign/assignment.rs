use super::*;
#[test]
fn g1_off_and_other_values_keep_requested_reviewer() {
    // An unset or automatic policy prefers another vendor; only an
    // explicit silent policy keeps the requested reviewer, and then
    // announces the same-vendor assignment.
    for diversity in [Some("off"), Some("runtime"), Some("model")] {
        let fx = fixture(diversity, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
        let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned");
        assert_eq!(assigned_to(&outcome), "rev-x", "{diversity:?}");
        assert_eq!(field(&task(&fx), "reviewerAgentId"), s("rev-x"));
        assert_eq!(field(&task(&fx), "independence"), s("same_vendor"));
        assert!(substitution_notices(&outcome).is_empty(), "{diversity:?}");
        assert_eq!(count(&fx, "review.reviewer_substituted"), 0);
        assert_eq!(count(&fx, "review.assigned"), 1);
        assert_eq!(fallback_notices(&outcome).len(), 1, "{diversity:?}");
        assert_eq!(count(&fx, "review.same_vendor_fallback"), 1);
    }
    for diversity in [None, Some("auto")] {
        let fx = fixture(diversity, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
        let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned");
        assert_eq!(assigned_to(&outcome), "rev-y", "{diversity:?}");
        assert_eq!(field(&task(&fx), "reviewerAgentId"), s("rev-y"));
        assert_eq!(field(&task(&fx), "independence"), s("cross_vendor"));
        assert_eq!(substitution_notices(&outcome).len(), 1, "{diversity:?}");
    }
}

#[test]
fn g2_prefer_substitutes_visibly_and_audits_once() {
    let fx = fixture(
        Some("prefer"),
        &[("rev-x", "openai"), ("rev-y", "anthropic")],
    );
    let output = wefton_feature_ports::review::ReviewService::assign_review(
        &fx.coordinator,
        TASK,
        LEAD,
        "rev-x",
        None,
        false,
        None,
    )
    .expect("assigned");
    let JsonValue::Object(output) = output else {
        panic!("assign output is an object")
    };
    // Live 12-28: the substitution named nobody's reason. It now says
    // who got the review and why (rev-x shares the worker's vendor).
    let expected = "review.reviewer_substituted: requested rev-x replaced by rev-y (same vendor as the author) / 已改派審查者：請求 rev-x，改派 rev-y（與作者同廠商）";
    match output.get("warnings") {
        Some(JsonValue::Array(warnings)) => {
            assert!(warnings.contains(&s(expected)), "{warnings:?}")
        }
        other => panic!("warnings missing: {other:?}"),
    }
    let current = task(&fx);
    assert_eq!(field(&current, "reviewerAgentId"), s("rev-y"));
    assert_eq!(field(&current, "independence"), s("cross_vendor"));
    let rows: Vec<_> = audits(&fx)
        .into_iter()
        .filter(|(name, _)| name == "review.reviewer_substituted")
        .collect();
    assert_eq!(rows.len(), 1);
    let data = &rows[0].1;
    assert_eq!(data.get("requestedReviewerAgentId"), Some(&s("rev-x")));
    assert_eq!(data.get("reviewerAgentId"), Some(&s("rev-y")));
    assert_eq!(data.get("projectId"), Some(&s(PROJECT)));
    assert_eq!(data.get("taskId"), Some(&s(TASK)));
    assert_eq!(
        data.get("requestMessageId"),
        Some(&field(&current, "reviewRequestMessageId"))
    );
    assert_eq!(count(&fx, "review.assigned"), 1);
}

#[test]
fn g4_require_refuses_without_override() {
    // No seat of another vendor exists: the review is held with its
    // reason (it waits, retryable), not silently same-vendor.
    let fx = fixture(Some("require"), &[("rev-x", "openai")]);
    set_up(&fx, "openai.cli");
    let error = assign(&fx, LEAD, "rev-x", false).expect_err("held");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(reason(&error), "review_waits_for_other_vendor");
    assert!(
        error.message.contains("review.diversity=require"),
        "{error:?}"
    );
    assert!(!task(&fx).fields.contains_key("reviewerAgentId"));
    assert!(task(&fx).fields.contains_key("reviewSeatWait"));
    assert!(audits(&fx).is_empty(), "no audit");
    // The static check still refuses a same-vendor reviewer outright.
    let error = check_assign_diversity(&fx.coordinator, TASK, "rev-x", false, LEAD)
        .expect_err("check refuses");
    assert_eq!(reason(&error), "review_diversity_unmet");
    // A free seat of another vendor satisfies require: assigned.
    set_up(&fx, "anthropic.cli");
    seat(&fx, "rev-y", "anthropic", "IDLE");
    let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned across vendors");
    assert_eq!(assigned_to(&outcome), "rev-y");
    assert_eq!(field(&task(&fx), "independence"), s("cross_vendor"));
}

#[test]
fn g5_require_human_override_bypasses_truthfully() {
    let fx = fixture(Some("require"), &[("rev-x", "openai")]);
    check_assign_diversity(&fx.coordinator, TASK, "rev-x", true, HUMAN).expect("check bypassed");
    let outcome = assign(&fx, HUMAN, "rev-x", true).expect("assigned");
    assert_eq!(assigned_to(&outcome), "rev-x");
    let current = task(&fx);
    assert_eq!(field(&current, "reviewerAgentId"), s("rev-x"));
    assert_eq!(
        field(&current, "reviewDiversityOverride"),
        JsonValue::Bool(true)
    );
    assert_eq!(count(&fx, "review.diversity_override"), 1);
    assert!(
        !outcome
            .notices
            .iter()
            .any(|notice| notice == "review.diversity_override_unused")
    );
}

/// Both sides' g6 in one body: the live lease holder overrides like a
/// person (main: a person or the leader may); anybody else is refused
/// before anything is looked at or written. Both names stay so neither
/// side's test is dropped by the join.
fn g6_override_checks() {
    let fx = fixture(Some("require"), &[("rev-x", "openai")]);
    // The live lease holder overrides like a person; anybody else is
    // refused before anything is looked at or written.
    let outcome = assign(&fx, LEAD, "rev-x", true).expect("holder overrides");
    assert_eq!(assigned_to(&outcome), "rev-x");
    assert_eq!(
        field(&task(&fx), "reviewDiversityOverride"),
        JsonValue::Bool(true)
    );
    let before = task(&fx);
    let audited = audits(&fx).len();
    for actor in ["agent:worker", "agent:ghost", "agent:rev-x"] {
        let error = assign(&fx, actor, "rev-x", true).expect_err("refused");
        assert_eq!(error.code, ErrorCode::Forbidden, "{actor}");
        assert_eq!(reason(&error), "leader_required", "{actor}");
        let error = check_assign_diversity(&fx.coordinator, TASK, "rev-x", true, actor)
            .expect_err("check refuses");
        assert_eq!(error.code, ErrorCode::Forbidden, "{actor}");
        assert_eq!(reason(&error), "leader_required", "{actor}");
    }
    assert_eq!(task(&fx), before);
    assert_eq!(audits(&fx).len(), audited);
    check_assign_diversity(&fx.coordinator, TASK, "rev-x", true, LEAD).expect("the leader may");
}

#[test]
fn g6_override_needs_the_top_authority() {
    g6_override_checks();
}

#[test]
fn g6_only_a_person_or_the_leader_may_override() {
    g6_override_checks();
}

#[test]
fn g7_unneeded_override_is_reported_unused() {
    let fx = fixture(Some("require"), &[("rev-x", "anthropic")]);
    let output = wefton_feature_ports::review::ReviewService::assign_review(
        &fx.coordinator,
        TASK,
        HUMAN,
        "rev-x",
        None,
        true,
        None,
    )
    .expect("assigned");
    let JsonValue::Object(output) = output else {
        panic!("assign output is an object")
    };
    match output.get("warnings") {
        Some(JsonValue::Array(warnings)) => assert!(
            warnings.contains(&s("review.diversity_override_unused")),
            "{warnings:?}"
        ),
        other => panic!("warnings missing: {other:?}"),
    }
    let current = task(&fx);
    assert_eq!(field(&current, "reviewerAgentId"), s("rev-x"));
    assert_eq!(
        field(&current, "reviewDiversityOverride"),
        JsonValue::Bool(false)
    );
    assert_eq!(count(&fx, "review.diversity_override"), 0);
    assert_eq!(count(&fx, "review.assigned"), 1);
}

type Case = (
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static str,
    bool,
);

#[test]
fn g8_identical_reassign_writes_no_second_audit() {
    let cases: [Case; 2] = [
        (
            "prefer",
            &[("rev-x", "openai"), ("rev-y", "anthropic")],
            LEAD,
            false,
        ),
        ("require", &[("rev-x", "openai")], HUMAN, true),
    ];
    for (diversity, reviewers, actor, override_diversity) in cases {
        let fx = fixture(Some(diversity), reviewers);
        let first = assign(&fx, actor, "rev-x", override_diversity).expect("first");
        assert!(first.review_request.is_some());
        let audited = audits(&fx).len();
        let messages = fx
            .ports
            .store
            .list("messages", &|_| true)
            .expect("list")
            .len();
        let before = task(&fx);
        let second = assign(&fx, actor, "rev-x", override_diversity).expect("second");
        assert!(
            second.review_request.is_none(),
            "{diversity}: nothing re-sent"
        );
        assert_eq!(audits(&fx).len(), audited, "{diversity}: no second audit");
        assert_eq!(task(&fx), before, "{diversity}: task untouched");
        assert_eq!(
            fx.ports
                .store
                .list("messages", &|_| true)
                .expect("list")
                .len(),
            messages
        );
        assert_eq!(count(&fx, "review.assigned"), 1);
    }
}

#[test]
fn successful_assignment_retry_clears_refusal_once() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    assign(&fx, LEAD, "rev-x", false).unwrap();
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields
                .insert("reviewAssignRefusedState".into(), s("blocked"));
            row.fields
                .insert("reviewAssignRefusedAt".into(), s("earlier"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    assign(&fx, LEAD, "rev-x", false).unwrap();
    let cleared = task(&fx);
    assert!(!cleared.fields.contains_key("reviewAssignRefusedState"));
    assert!(!cleared.fields.contains_key("reviewAssignRefusedAt"));
    assign(&fx, LEAD, "rev-x", false).unwrap();
    assert_eq!(task(&fx), cleared);
    assert_eq!(count(&fx, "review.assigned"), 1);
}

#[test]
fn g9_verdict_replay_reads_the_collection_it_writes() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    assign(&fx, LEAD, "rev-x", false).expect("assigned");
    let recorder = recorder(&fx);
    let request = pass_by_rev_x();
    record_review(&recorder, &request).expect("first verdict");
    let audited = audits(&fx).len();
    record_review(&recorder, &request).expect("second verdict is a replay");
    assert_eq!(audits(&fx).len(), audited, "replay commits nothing");
    let store = &fx.ports.store;
    let rows = store.list("review-records", &|_| true).expect("list");
    assert_eq!(rows.len(), 1);
    assert!(
        store
            .list("review_records", &|_| true)
            .expect("list")
            .is_empty()
    );
    assert_eq!(count(&fx, "task.review"), 1);
    match field(&task(&fx), "reviews") {
        JsonValue::Array(reviews) => assert_eq!(reviews.len(), 1),
        other => panic!("reviews: {other:?}"),
    }
    let obligation = store.audits.lock().expect("audits")[0].clone();
    let batch = |collection: &str| {
        validate_audited_batch(
            &[AuditedChange::Insert {
                collection: collection.to_string(),
                record: InsertRecord {
                    id: rows[0].id.clone(),
                    fields: rows[0].fields.clone(),
                },
            }],
            std::slice::from_ref(&obligation),
        )
    };
    batch("review-records").expect("canonical name admitted");
    assert_eq!(
        batch("review_records").expect_err("alias refused").code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn g10_record_honors_the_stored_override() {
    let fx = fixture(Some("require"), &[("rev-x", "openai")]);
    assign(&fx, HUMAN, "rev-x", true).expect("overridden assignment");
    record_review(&recorder(&fx), &pass_by_rev_x()).expect("verdict recorded");
    assert_eq!(count(&fx, "task.review"), 1);

    let fx = fixture(Some("require"), &[("rev-x", "openai")]);
    assign(&fx, HUMAN, "rev-x", true).expect("overridden assignment");
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields
                .insert("reviewDiversityOverride".into(), JsonValue::Bool(false));
            Ok(None)
        })
        .expect("clear stored flag");
    let error = record_review(&recorder(&fx), &pass_by_rev_x()).expect_err("refused");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason(&error), "review_diversity_unmet");
    assert_eq!(count(&fx, "task.review"), 0);
}

#[test]
fn assign_persists_the_reported_diff_and_bounds_large_excerpts() {
    let runner = Arc::new(wefton_process::worktree_git::GitRunAdapter);
    let reviewers = &[("rev-c", "anthropic")];
    let fx = fixture_with_ports(None, reviewers, runner.clone(), runner.clone());
    let base = git_head(&fx.work);
    git_commit(&fx.work, "reported change", &[("a.txt", "reported\n")]);
    pin_base_tip(&fx, &base, &git_head(&fx.work));
    std::fs::write(fx.work.join("a.txt"), "unreported\n").expect("dirty worktree");

    assign(&fx, LEAD, "rev-c", false).expect("assigned");
    let JsonValue::String(stored) = field(&task(&fx), "diffText") else {
        panic!("missing reported diff");
    };
    assert!(
        stored.starts_with("diff --git a/a.txt b/a.txt\n"),
        "{stored}"
    );
    assert!(stored.contains("+reported\n"), "{stored}");
    assert!(!stored.contains("unreported"), "{stored}");
    #[cfg(target_os = "linux")]
    assert_eq!(stored, assigned_diff_text(&fx));

    let fx_big = fixture_with_ports(None, reviewers, runner.clone(), runner);
    let base = git_head(&fx_big.work);
    let big = "long reported line\n".repeat(16_000);
    git_commit(
        &fx_big.work,
        "large reported change",
        &[("a.txt", "first change\n"), ("z.txt", &big)],
    );
    pin_base_tip(&fx_big, &base, &git_head(&fx_big.work));

    assign(&fx_big, LEAD, "rev-c", false).expect("assigned with a large diff");
    let JsonValue::String(stored) = field(&task(&fx_big), "diffText") else {
        panic!("missing large diff excerpt");
    };
    assert!(stored.contains("+first change\n"));
    assert!(stored.len() <= 262_144, "stored {} bytes", stored.len());
    #[cfg(target_os = "linux")]
    {
        assert!(stored.contains("the diff is cut here"));
        assert!(!stored.contains("no room on the data disk"), "{stored}");
        assert!(!stored.contains("資料磁碟沒有空間"));
        assert!(stored.contains("z.txt"), "{stored}");
        assert!(stored.contains("2 changed entries: 1 shown as text, 1 noted"));
        let patch = assigned_diff_text(&fx_big);
        assert!(
            patch.len() > 262_144,
            "copy patch has {} bytes",
            patch.len()
        );
        assert!(patch.contains("+long reported line\n"));
    }
    #[cfg(not(target_os = "linux"))]
    {
        assert_eq!(stored.len(), 262_144);
        assert!(stored.ends_with("... stored diff truncated at 262144 bytes"));
    }
}

#[test]
fn assign_omits_diff_text_without_a_report_range() {
    let fx = fixture(None, &[("rev-c", "anthropic")]);
    assign(&fx, LEAD, "rev-c", false).expect("assigned without a report range");
    assert!(!task(&fx).fields.contains_key("diffText"));
}

#[cfg(target_os = "linux")]
#[test]
fn assign_omits_diff_text_without_a_range_even_with_worktree_changes() {
    let runner = Arc::new(wefton_process::worktree_git::GitRunAdapter);
    let fx = fixture_with_ports(None, &[("rev-c", "anthropic")], runner.clone(), runner);
    git_commit(&fx.work, "no range", &[("a.txt", "changed\n")]);
    std::fs::write(fx.work.join("a.txt"), "dirty\n").unwrap();
    assign(&fx, LEAD, "rev-c", false).expect("assigned without a report range");
    assert!(!task(&fx).fields.contains_key("diffText"));
}

#[test]
fn recorded_resolver_is_ineligible_not_an_error() {
    // §B: the automatic search must skip a recorded resolver instead
    // of aborting; malformed history still refuses.
    let fx = fixture(
        None,
        &[("agent_aaa01", "openai"), ("agent_bbb02", "anthropic")],
    );
    let seed = |history: JsonValue| {
        fx.ports
            .store
            .update("tasks", TASK, None, &mut |task| {
                task.fields
                    .insert("integrationResolvers".into(), history.clone());
                Ok(Some(task.clone()))
            })
            .expect("seed resolver history");
    };
    let check = |reviewer: &str| {
        wefton_feature_ports::review::ReviewService::cross_vendor(&fx.coordinator, TASK, reviewer)
    };
    seed(JsonValue::Array(vec![JsonValue::String(
        "agent:agent_aaa01".into(),
    )]));
    assert!(!check("agent_aaa01").expect("recorded resolver is skipped"));
    assert!(check("agent_bbb02").expect("unlisted reviewer still checks out"));
    seed(JsonValue::Array(vec![JsonValue::Bool(true)]));
    let error = check("agent_bbb02").expect_err("malformed history refuses");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(reason(&error), "reviewer_invalid");
}

#[test]
fn part5_probe_cross_vendor_resolver() {
    for key in ["integrationResolvers", "integrationAuthors"] {
        for principal in ["agent:agent_rev1", "agent_rev1"] {
            let fx = fixture(
                None,
                // The listed one wrote too, so the next is of a third vendor.
                &[("agent_rev1", "anthropic"), ("agent_rev2", "google")],
            );
            let check = |id: &str| {
                wefton_feature_ports::review::ReviewService::cross_vendor(&fx.coordinator, TASK, id)
            };
            let seed = |name: &str, value: JsonValue| {
                fx.ports
                    .store
                    .update("tasks", TASK, None, &mut |task| {
                        task.fields.insert(name.into(), value.clone());
                        Ok(Some(task.clone()))
                    })
                    .unwrap()
            };
            assert!(check("agent_rev1").unwrap());
            seed(key, JsonValue::Array(vec![s(principal)]));
            assert!(!check("agent_rev1").expect("a listed reviewer is skipped"));
            assert!(check("agent_rev2").expect("search reaches the next reviewer"));
            let err = assign(&fx, LEAD, "agent_rev1", false).expect_err("manual exclusion");
            assert_eq!(reason(&err), "reviewer_invalid");
            let other = if key == "integrationResolvers" {
                "integrationAuthors"
            } else {
                "integrationResolvers"
            };
            seed("resolutionBatch", s("batch_test"));
            assert_eq!(
                reason(&check("agent_rev1").unwrap_err()),
                "reviewer_invalid"
            );
            for bad in [
                s("not an array"),
                JsonValue::Array(vec![JsonValue::Bool(true)]),
                JsonValue::Array(vec![s("agent:")]),
            ] {
                seed(other, bad);
                assert_eq!(
                    reason(&check("agent_rev1").unwrap_err()),
                    "reviewer_invalid"
                );
            }
        }
    }
}
#[test]
fn g5b_model_override_refused() {
    let fx = fixture(Some("require"), &[("rev-x", "openai")]);
    assert!(check_assign_diversity(&fx.coordinator, TASK, "rev-x", true, "model:atlas").is_err());
    assert!(assign(&fx, "model:atlas", "rev-x", true).is_err());
    assert_eq!(count(&fx, "review.diversity_override"), 0);
}

#[test]
fn g5c_missing_worktree_names_the_assign_command() {
    let fx = fixture(Some("require"), &[("rev-x", "openai")]);
    fx.ports
        .store
        .update("agents", "worker", None, &mut |row| {
            row.fields.remove("worktree");
            Ok(None)
        })
        .expect("worktree removed");
    let error = assign(&fx, HUMAN, "rev-x", true).unwrap_err();
    assert_eq!(reason(&error), "worktree_missing");
    assert!(
        error.message.contains(
            "wefton review assign task_1 --project test-project --actor human:alex --reviewer rev-x"
        ),
        "{}",
        error.message
    );
    assert!(
        error.message.contains("worker"),
        "names the assignee: {}",
        error.message
    );
}

#[test]
fn model_claim_assigns_no_reviews() {
    let fx = fixture(
        Some("prefer"),
        &[("rev-x", "openai"), ("rev-y", "anthropic")],
    );
    assert!(assign(&fx, "model:atlas", "rev-x", false).is_err());
}

fn fallback_notices(outcome: &AssignOutcome) -> Vec<&String> {
    outcome
        .notices
        .iter()
        .filter(|notice| notice.starts_with("review.same_vendor_fallback"))
        .collect()
}

/// Another vendor is the default: a same-vendor request is replaced
/// by an idle cross-vendor reviewer.
#[test]
fn default_substitutes_cross_vendor_reviewer() {
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    assert_eq!(assigned_to(&outcome), "rev-y");
    assert_eq!(field(&task(&fx), "reviewerAgentId"), s("rev-y"));
    assert_eq!(field(&task(&fx), "independence"), s("cross_vendor"));
    assert_eq!(substitution_notices(&outcome).len(), 1);
}

/// When no other vendor can and the answer is yes, the same-vendor
/// assignment says so in the answer, the record and the notice.
/// Unanswered, the review waits for the answer instead.
#[test]
fn answered_fallback_is_announced() {
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    let outcome = assign(&fx, LEAD, "rev-x", false).expect("assigned");
    assert_eq!(assigned_to(&outcome), "rev-x");
    assert_eq!(field(&task(&fx), "independence"), s("same_vendor"));
    assert_eq!(fallback_notices(&outcome).len(), 1);
    assert_eq!(
        field(&task(&fx), "reviewSameVendorFallback"),
        JsonValue::Bool(true)
    );
    assert_eq!(count(&fx, "review.same_vendor_fallback"), 1);
    for notice in fallback_notices(&outcome) {
        assert!(
            !notice.contains("cross-vendor"),
            "nowhere cross-vendor: {notice}"
        );
    }
    for warning in &outcome.warnings {
        let text = format!("{warning:?}");
        assert!(
            !text.contains("cross-vendor"),
            "nowhere cross-vendor: {text}"
        );
    }
    let waiting = fixture(None, &[("rev-x", "openai")]);
    let error = assign(&waiting, LEAD, "rev-x", false).expect_err("waits for the answer");
    assert_eq!(reason(&error), "review_waits_for_other_vendor");
    assert!(
        error.message.contains("may a vendor review its own work"),
        "{}",
        error.message
    );
}

/// The leader's flag keeps the requested reviewer although another
/// vendor could, and is recorded.
#[test]
fn override_keeps_requested_and_is_recorded() {
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let outcome = assign(&fx, HUMAN, "rev-x", true).expect("assigned");
    assert_eq!(assigned_to(&outcome), "rev-x");
    assert_eq!(field(&task(&fx), "reviewerAgentId"), s("rev-x"));
    assert_eq!(
        field(&task(&fx), "reviewDiversityOverride"),
        JsonValue::Bool(true)
    );
    assert_eq!(count(&fx, "review.diversity_override"), 1);
    assert!(substitution_notices(&outcome).is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn assign_uses_the_repair_tip_even_when_worker_head_differs() {
    use wefton_feature_ports::review::ReviewService;
    for partitioned in [false, true] {
        let runner = Arc::new(wefton_process::worktree_git::GitRunAdapter);
        let fx = fixture_with_ports(
            Some("require"),
            &[("rev-c", "anthropic"), ("rev-d", "google")],
            runner.clone(),
            runner,
        );
        let base = git_head(&fx.work);
        git_commit(
            &fx.work,
            "repair",
            &[("a.txt", "repaired\n"), ("docs/b", "text\n")],
        );
        let repair = git_head(&fx.work);
        git(
            &fx.work,
            &["update-ref", &format!("refs/wefton/repair/{TASK}"), &repair],
        );
        git_commit(&fx.work, "later", &[("a.txt", "later worker edit\n")]);
        pin_base_tip(&fx, &base, &repair);
        fx.ports
            .store
            .update("tasks", TASK, None, &mut |row| {
                row.fields.insert("repairCommit".into(), s(&repair));
                Ok(Some(row.clone()))
            })
            .unwrap();
        if partitioned {
            let assignments = [
                ("p1", "source", "rev-c", "a.txt"),
                ("p2", "docs", "rev-d", "docs/b"),
            ]
            .map(|(part, area, reviewer, file)| {
                obj(vec![
                    ("part", s(part)),
                    ("area", s(area)),
                    ("reviewer", s(reviewer)),
                    ("files", JsonValue::Array(vec![s(file)])),
                ])
            });
            fx.coordinator
                .assign_partitioned_review(TASK, LEAD, &assignments)
                .unwrap();
            assert_eq!(field(&task(&fx), "reviewPartsOid"), s(&repair));
        } else {
            assign(&fx, LEAD, "rev-c", false).expect("assigned");
            assert_eq!(
                std::fs::read_to_string(assigned_copy_dir(&fx).join("a.txt")).unwrap(),
                "repaired\n"
            );
        }
    }
}

#[test]
fn review_start_failure_is_told_once_per_revision_and_ignored_after_dispatch() {
    use wefton_feature_ports::review::ReviewService;
    let fx = fixture(Some("off"), &[("rev-x", "openai")]);
    let fail = || {
        fx.coordinator
            .note_start_failure(TASK, LEAD, "no room")
            .unwrap()
    };
    fail();
    fail();
    assert_eq!(notices_to(&fx, "lead", "could not start").len(), 1);
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(2)),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    fail();
    assert_eq!(notices_to(&fx, "lead", "could not start").len(), 2);
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(3)),
            );
            row.fields
                .insert("reviewRequestMessageId".into(), s("sent"));
            row.fields.remove("reviewSeatWait");
            Ok(Some(row.clone()))
        })
        .unwrap();
    fail();
    assert_eq!(notices_to(&fx, "lead", "could not start").len(), 2);
    assert!(!task(&fx).fields.contains_key("reviewSeatWait"));
}
