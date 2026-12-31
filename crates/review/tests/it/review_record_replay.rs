#[test]
fn r13b_named_request_is_refused_when_a_newer_matching_request_exists() {
    let state = make_state();
    seed_task(&state, 0, vec![]);
    seed_request(&state);
    let other = obj(vec![
        ("format", n(2)),
        ("head", s("h9")),
        ("diffSha256", s("d9")),
    ]);
    seed_request_with(
        &state,
        Seed {
            id: "msg_req_other",
            from: "lead",
            seq: 2,
            model: "model-x",
            artifact: other,
        },
    );
    let recorder = recorder_over(&state);
    let mut named = record_request(Verdict::Pass, "fine");
    named.request_message_id = Some("msg_req1".to_string());
    seed_request_with(
        &state,
        Seed {
            id: "msg_req3",
            from: "lead",
            seq: 3,
            model: "model-x",
            artifact: artifact(),
        },
    );
    let error = record_review(&recorder, &named).expect_err("named request is stale");
    assert_eq!(reason_of(&error), "review_request_stale");
    assert_eq!(reviews_len(&state), 0);
    named.request_message_id = Some("msg_req3".to_string());
    record_review(&recorder, &named).expect("the newest request is accepted");
    let review = first_review(&task_record(&state, TASK));
    assert_eq!(review.get("requestMessageId"), Some(&s("msg_req3")));
}

#[test]
fn r13b_named_request_ignores_newer_requests_for_another_artifact() {
    let state = make_state();
    seed_task(&state, 0, vec![]);
    seed_request(&state);
    seed_request_with(
        &state,
        Seed {
            id: "msg_req_other",
            from: "lead",
            seq: 2,
            model: "model-x",
            artifact: obj(vec![
                ("format", n(2)),
                ("head", s("h9")),
                ("diffSha256", s("d9")),
            ]),
        },
    );
    let recorder = recorder_over(&state);
    let mut named = record_request(Verdict::Pass, "fine");
    named.request_message_id = Some("msg_req1".to_string());
    record_review(&recorder, &named).expect("named request is not superseded");
    let review = first_review(&task_record(&state, TASK));
    assert_eq!(review.get("requestMessageId"), Some(&s("msg_req1")));
}

#[test]
fn r13b_implicit_replay_must_resolve_to_the_stored_request() {
    let state = make_state();
    seed_task(&state, 0, vec![]);
    seed_request(&state);
    let recorder = recorder_over(&state);
    let pass = record_request(Verdict::Pass, "fine");
    record_review(&recorder, &pass).expect("first");
    record_review(&recorder, &pass).expect("implicit replay of the same binding");
    seed_request_with(
        &state,
        Seed {
            id: "msg_req_other",
            from: "lead",
            seq: 2,
            model: "model-x",
            artifact: artifact(),
        },
    );
    let error = record_review(&recorder, &pass).expect_err("replay resolves to another request");
    assert_eq!(reason_of(&error), "review_request_mismatch");
    assert_eq!(reviews_len(&state), 1);
}

#[test]
fn r13b_missing_model_on_either_side_is_refused() {
    let state = make_state();
    seed_task(&state, 0, vec![]);
    seed_request_with(
        &state,
        Seed {
            id: "msg_no_model",
            from: "lead",
            seq: 1,
            model: "",
            artifact: artifact(),
        },
    );
    let recorder = recorder_over(&state);
    let pass = record_request(Verdict::Pass, "fine");
    let error = record_review(&recorder, &pass).expect_err("request without model");
    assert_eq!(reason_of(&error), "review_model_missing");
    let mut named = pass.clone();
    named.request_message_id = Some("msg_no_model".to_string());
    let error = record_review(&recorder, &named).expect_err("named request without model");
    assert_eq!(reason_of(&error), "review_model_missing");
    assert_eq!(reviews_len(&state), 0);

    let state = make_state();
    seed_task(&state, 0, vec![]);
    seed_request(&state);
    let ports: Arc<dyn StatePorts> = state.clone();
    let copies = Arc::new(copies_of(&state));
    let mut map = fake_agents(None).agents.clone();
    map.insert(
        "rev".to_string(),
        obj(vec![
            ("name", s("Reviewer")),
            ("runtimePluginId", s("openai.codex")),
        ]),
    );
    let agents = Arc::new(agents::FakeAgents {
        agents: map,
        leader: Some("lead".to_string()),
        members: BTreeMap::new(),
    });
    let recorder = review_recorder(ports, agents, copies).with_clock(Arc::new(FakeClock));
    let error = record_review(&recorder, &pass).expect_err("reviewer without model");
    assert_eq!(reason_of(&error), "review_model_missing");
    assert_eq!(reviews_len(&state), 0);
}

#[test]
fn r13b_copy_detached_on_refusal_and_replay() {
    let state = make_state();
    seed_task(&state, 0, vec![]);
    seed_request(&state);
    let (_base, dir, data, work) = attach_copy_to_task(&state, "tmp_copy_a");
    let recorder = recorder_over(&state);
    let mut wrong = record_request(Verdict::Pass, "fine");
    wrong.artifact = Some(obj(vec![
        ("format", n(2)),
        ("head", s("h9")),
        ("diffSha256", s("d9")),
    ]));
    let error = record_review(&recorder, &wrong).expect_err("artifact mismatch");
    assert_eq!(reason_of(&error), "review_artifact_mismatch");
    assert_eq!(
        field(&task_record(&state, TASK), "reviewCopy"),
        JsonValue::Null
    );
    assert!(!dir.exists(), "copy directory removed on the refusal path");
    rm(&data);
    rm(&work);

    let state = make_state();
    seed_task(&state, 0, vec![]);
    seed_request(&state);
    let recorder = recorder_over(&state);
    let pass = record_request(Verdict::Pass, "fine");
    record_review(&recorder, &pass).expect("first");
    let (_base, dir, data, work) = attach_copy_to_task(&state, "tmp_copy_b");
    record_review(&recorder, &pass).expect("replay");
    assert_eq!(
        field(&task_record(&state, TASK), "reviewCopy"),
        JsonValue::Null
    );
    assert!(!dir.exists(), "copy directory removed on the replay path");
    rm(&data);
    rm(&work);
}

#[test]
fn r13b_bad_signature_keeps_copy_and_self_review_detaches() {
    let state = make_state();
    seed_task(&state, 0, vec![]);
    let (_base, dir, data, work) = attach_copy_to_task(&state, "tmp_copy_sig");
    let before = field(&task_record(&state, TASK), "reviewCopy");
    assert_ne!(before, JsonValue::Null);
    let recorder = recorder_over(&state);
    let mut forged = record_request(Verdict::Pass, "fine");
    forged.actor = "agent:worker".to_string();
    let error = record_review(&recorder, &forged).expect_err("signature mismatch");
    assert_eq!(reason_of(&error), "reviewer_signature_mismatch");
    assert_eq!(
        field(&task_record(&state, TASK), "reviewCopy"),
        before,
        "bad signature leaves the copy attached"
    );
    assert!(
        dir.exists(),
        "copy directory remains on the bad signature path"
    );
    rm(&data);
    rm(&work);

    let state = make_state();
    seed_task(&state, 0, vec![("assignee", s("rev"))]);
    let (_base, dir, data, work) = attach_copy_to_task(&state, "tmp_copy_self");
    let recorder = recorder_over(&state);
    let error = record_review(&recorder, &record_request(Verdict::Pass, "mine"))
        .expect_err("assignee cannot review");
    assert_eq!(reason_of(&error), "reviewer_is_assignee");
    assert_eq!(
        field(&task_record(&state, TASK), "reviewCopy"),
        JsonValue::Null
    );
    assert!(
        !dir.exists(),
        "copy directory removed on the self-review path"
    );
    rm(&data);
    rm(&work);
}

const EMPTY_SNAPSHOT: &str = "4f53cda18c2baa0c0354bb5f9a3ecbe5ed12ab4d8e11ba873c2f11161202b945";

fn snapshot_review(reviewer: &str, head: &str) -> JsonValue {
    obj(vec![
        ("id", s(&format!("task_1:{reviewer}:{head}"))),
        ("reviewerAgentId", s(reviewer)),
        ("verdict", s("PASS")),
        ("reportRevision", n(1)),
        (
            "artifact",
            obj(vec![
                ("format", n(2)),
                ("head", s(head)),
                ("diffSha256", s(EMPTY_SNAPSHOT)),
            ]),
        ),
    ])
}

#[test]
fn r13b_verify_checks_each_review_against_its_own_snapshot() {
    let tree = fresh_dir("r13b-verify-each");
    let tree_text = tree.to_string_lossy().into_owned();
    let data = fresh_dir("r13b-verify-data");
    ensure_git_repo(&tree);
    std::fs::write(tree.join("a.txt"), "a\n").expect("write");
    commit_worktree(&tree);
    let head_a = git_head(&tree);
    let head_b = "b".repeat(40);
    let state = make_state();
    seed_task(
        &state,
        0,
        vec![(
            "reviews",
            JsonValue::Array(vec![
                snapshot_review("rev", &head_a),
                snapshot_review("rev2", &head_b),
            ]),
        )],
    );
    let ports: Arc<dyn StatePorts> = state.clone();
    let cli = review_cli(
        ports,
        fake_agents(Some(&tree_text)),
        Arc::new(sessions::StubSessions),
        history::history_real(&data),
        Arc::new(copies_of(&state)),
    );
    let result = verify_reviews(
        &cli,
        &VerifyRequest {
            task_id: TASK.to_string(),
            project_id: Some(PROJECT.to_string()),
            actor: "human:alex".to_string(),
        },
    )
    .expect("verify never errors on an unreadable tree");
    assert_eq!(result.reviews.len(), 2);
    assert_eq!(result.reviews[0].status, ReviewFreshness::Fresh);
    assert_eq!(result.reviews[0].reason.as_deref(), None);
    assert_eq!(
        result.reviews[1].status,
        ReviewFreshness::Stale,
        "the second review has no snapshot of its own"
    );
    assert_eq!(result.status, VerifyStatus::Stale);
    assert_eq!(verify_exit_code(result.status), 3);
    rm(&tree);
}

#[test]
fn r13b_fingerprint_unreadable_untracked_file_is_unavailable() {
    let tree = fresh_dir("r13b-unreadable");
    std::fs::write(tree.join("unreadable.txt"), "x").expect("write");
    let tree_text = tree.to_string_lossy().into_owned();
    let diff = Arc::new(Mutex::new("diff".to_string()));
    let route = git_route_with(diff, "unreadable.txt\0", None);
    let probe = history::history_over(route.clone());
    let error = wefton_review::review_history::artifact_fingerprint(&probe, &tree, None, &wefton_foundation::git_repo::GitRepo::wefton_made())
        .expect_err("an unreadable untracked file is an error, not a Missing entry");
    assert_eq!(error.code, ErrorCode::IoError);

    let state = make_state();
    seed_task(
        &state,
        0,
        vec![(
            "reviews",
            JsonValue::Array(vec![obj(vec![
                ("id", s("task_1:rev:1")),
                ("reviewerAgentId", s("rev")),
                ("verdict", s("PASS")),
                ("reportRevision", n(1)),
                ("artifact", artifact()),
            ])]),
        )],
    );
    let result = verify_route(&state, Some(&tree_text), route);
    assert_eq!(result.status, VerifyStatus::Unverifiable);
    assert_eq!(result.reviews[0].status, ReviewFreshness::Unavailable);
    assert_eq!(verify_exit_code(result.status), 1);
    rm(&tree);
}
