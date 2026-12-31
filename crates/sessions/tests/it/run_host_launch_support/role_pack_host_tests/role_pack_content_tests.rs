//! Role pack content, listing, and quota tests.
use super::*;

#[test]
fn turn_text_has_prompt_pack_brief_in_order() {
    for role in ["worker", "reviewer", "researcher", "dispatcher"] {
        let rig = if role == "reviewer" {
            review_rig()
        } else {
            rig()
        };
        *rig.agents.role.lock().unwrap() = role.into();
        let text = run(&rig, "run1", role == "worker");

        let profile = role;
        let prompt = text.find(&format!("Role profile: {profile}")).unwrap();
        let pack = text.find(&format!("Context pack (role: {role})")).unwrap();
        let brief = text.rfind("assembled prompt").unwrap();
        assert!(prompt < pack && pack < brief && text.ends_with("assembled prompt"));
        let heading = format!("## {}", wefton_session_rules::role_prompts::L2_TURN_HEADING);
        if matches!(role, "reviewer" | "researcher") {
            // Their sandbox reaches no wefton command: the first turn carries their full details.
            let details = text
                .find(&heading)
                .unwrap_or_else(|| panic!("{role}: {text}"));
            assert!(prompt < details && details < pack, "{role}");
            assert!(text.contains(&wefton_session_rules::role_prompts::l2_details(role).unwrap()));
        } else {
            assert!(!text.contains(&heading), "{role}");
        }
        if role == "researcher" {
            assert!(text.contains("report_path: unknown"));
        }
    }
}

#[test]
fn tierflag_turn_reads_the_brief_from_the_task() {
    let rig = rig();
    let text = |value: &str| JsonValue::String(value.into());
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".into(),
                fields: [
                    ("projectId".into(), text("p1")),
                    (
                        "description".into(),
                        text("The stored brief calls for one report."),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields.insert("task_id".into(), text("t1"));
            row.fields.insert("type".into(), text("QUESTION"));
            row.fields.insert(
                "body".into(),
                JsonValue::Object(
                    [
                        ("text".into(), text("Read the stored task brief.")),
                        ("useStoredTaskBrief".into(), JsonValue::Bool(true)),
                    ]
                    .into(),
                ),
            );
            Ok(None)
        })
        .unwrap();
    let prompt = run(&rig, "run1", false);
    assert_eq!(
        prompt
            .matches("The stored brief calls for one report.")
            .count(),
        1
    );
}

#[test]
fn second_turn_has_pack_without_prompt() {
    let rig = rig();
    rig.legacy_prompt_prefix();
    run(&rig, "run1", true);
    rig.routed.store(false, std::sync::atomic::Ordering::SeqCst);
    let text = run(&rig, "run2", true);
    assert!(!text.contains("Role profile:"));
    assert!(text.contains("Context pack (role: worker)"));
    assert!(text.ends_with("assembled prompt"));
}

#[test]
fn dispatcher_pack_lists_seats() {
    let rig = rig();
    *rig.agents.role.lock().unwrap() = "dispatcher".into();
    let seat = |name: &str, id: &str, role: &str, state: &str, message: &str| {
        rig.state
            .project
            .insert(
                "agents",
                &InsertRecord {
                    id: id.into(),
                    fields: [
                        ("name".into(), JsonValue::String(name.into())),
                        ("projectId".into(), JsonValue::String("p1".into())),
                        ("role".into(), JsonValue::String(role.into())),
                        ("status".into(), JsonValue::String(state.into())),
                        (
                            "currentTurn".into(),
                            JsonValue::Object(
                                [("messageId".into(), JsonValue::String(message.into()))].into(),
                            ),
                        ),
                        ("runtimePluginId".into(), JsonValue::String("rt".into())),
                        ("modelId".into(), JsonValue::String("model".into())),
                    ]
                    .into(),
                },
            )
            .unwrap();
    };
    rig.state
        .project
        .insert(
            "messages",
            &InsertRecord {
                id: "m_busy".into(),
                fields: [("task_id".into(), JsonValue::String("t9".into()))].into(),
            },
        )
        .unwrap();
    seat("one", "a2", "worker", "IDLE", "m_busy");
    seat("two", "a3", "worker", "BUSY", "m_busy");
    seat("old", "a4", "worker", "RETIRED", "");
    seat("boss", "a5", "leader", "IDLE", "");
    let text = run(&rig, "run1", false);
    assert!(
        text.contains("one [a2] worker rt model - busy task=t9 (agent_busy)"),
        "{text}"
    );
    assert!(
        text.contains("two [a3] worker rt model - busy task=t9 (agent_busy)"),
        "{text}"
    );
    assert!(!text.contains("old [a4]") && !text.contains("boss [a5]"));
}

#[test]
fn reviewer_short_report_survives_words_elsewhere_in_prompt() {
    let rig = review_rig();
    rig.state
        .project
        .update("tasks", "t1", None, &mut |row| {
            row.fields
                .insert("summary".into(), JsonValue::String("done".into()));
            Ok(None)
        })
        .unwrap();
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            let Some(JsonValue::Object(body)) = row.fields.get_mut("body") else {
                panic!("body")
            };
            body.insert(
                "text".into(),
                JsonValue::String("Please check what was done carefully.".into()),
            );
            Ok(None)
        })
        .unwrap();
    let text = run(&rig, "run1", false);
    assert!(text.contains("report: done"), "{text}");
}

#[test]
fn reviewer_pack_omits_report_already_in_review_request_body() {
    let rig = review_rig();
    let report = "TASK_REPORT t1: COMPLETE Fixed the bug tip=0123456789ab.\nCHECK unit: exit 0\nDONE: COMPLETE Verified with unit test.";
    rig.state
        .project
        .update("tasks", "t1", None, &mut |row| {
            row.fields
                .insert("summary".into(), JsonValue::String(report.into()));
            Ok(None)
        })
        .unwrap();
    let request = wefton_review_rules::review_directives::review_request_args(
        &wefton_review_rules::review_directives::ReviewRequestArgsInput {
            project_id: "p1".into(),
            task: JsonValue::Object(
                [
                    ("id".into(), JsonValue::String("t1".into())),
                    (
                        "description".into(),
                        JsonValue::String("goal: fix bug".into()),
                    ),
                    ("summary".into(), JsonValue::String(report.into())),
                ]
                .into(),
            ),
            assigner: JsonValue::Object([("id".into(), JsonValue::String("lead".into()))].into()),
            reviewer: JsonValue::Object([("id".into(), JsonValue::String("rev".into()))].into()),
            assignee: None,
            author_alias: None,
            reviewer_mounts: Vec::new(),
            key: "k1".into(),
            changed_files: None,
            artifact: None,
        },
    );
    let body_text = request.body.get("text").cloned().unwrap();
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            let Some(JsonValue::Object(body)) = row.fields.get_mut("body") else {
                panic!("body")
            };
            body.insert("text".into(), body_text.clone());
            Ok(None)
        })
        .unwrap();
    let text = run(&rig, "run1", false);
    assert_eq!(
        text.matches("DONE: COMPLETE Verified with unit test.")
            .count(),
        1,
        "worker report duplicated in reviewer prompt:\n{text}"
    );
    assert_eq!(
        text.matches("TASK_REPORT t1: COMPLETE Fixed the bug")
            .count(),
        1,
        "TASK_REPORT duplicated in reviewer prompt:\n{text}"
    );
}

#[test]
fn reviewer_pack_names_engineer_and_copy() {
    let rig = review_rig();
    let text = run(&rig, "run1", false);
    for expected in [
        "task: t1",
        "engineer: engineer1 openai.codex model1",
        "report: TASK_REPORT t1: complete",
        "diff_range: base-sha..tip-sha",
        "round: 2",
        "tier: T2",
    ] {
        assert!(text.contains(expected), "missing {expected}: {text}");
    }
    assert!(!text.contains("engineer_worktree:"));
    let copy_line = if cfg!(target_os = "linux") {
        "copy: /work".into()
    } else {
        format!("copy: {}", review_copy_dir())
    };
    assert!(text.contains(&copy_line), "missing {copy_line}: {text}");
}

#[test]
fn worker_pack_uses_stored_policy_and_rework() {
    let rig = rig();
    *rig.limits.lock().unwrap() = JsonValue::Object(
        [(
            "checks".into(),
            JsonValue::Object([("check-one".into(), JsonValue::String("command".into()))].into()),
        )]
        .into(),
    );
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields
                .insert("task_id".into(), JsonValue::String("t1".into()));
            Ok(None)
        })
        .unwrap();
    rig.state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".into(),
                fields: [(
                    "lastReworkFindings".into(),
                    JsonValue::String("repair evidence".into()),
                )]
                .into(),
            },
        )
        .unwrap();
    let text = run(&rig, "run1", true);
    for expected in [
        "task: t1",
        "worktree: /fixture/work",
        "checks: check-one",
        "rework: repair evidence",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
}

#[test]
fn researcher_pack_names_report_destination() {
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
    let report = rig
        .state
        .data_dir
        .path()
        .join("reports")
        .join("p1")
        .join("t1.md");
    let expected = format!("report_path: {}", report.display());
    assert!(
        text.contains(&expected),
        "{expected}
{text}"
    );
    assert!(text.contains("retention: bounded (see maintenance policy)"));
}

#[test]
fn worker_pack_includes_stored_branch_and_base() {
    for (field, content) in [("branch", "branch-a"), ("base", "base-a")] {
        let rig = rig();
        *rig.agents.changed_after_lock.lock().unwrap() = Some((field.into(), Some(content.into())));
        let text = run(&rig, "run1", true);
        assert!(text.contains(&format!("{field}: {content}")));
    }
}

#[test]
fn dispatcher_pack_has_resources_and_quota() {
    use wefton_contracts::usage_records::{
        MeasurementBasis, QuotaIdentity, ReadingCompleteness, ResetSemantics, UsageBinding,
    };
    use wefton_usage_rules::read_parse::{NormalizedRead, NormalizedWindow};
    let rig = build_rig_with_resource_provider(
        false,
        false,
        Arc::new(|| "cpu 16 cores, load 1.2; ram 12034/32000 MB free; disk 210000 MB free".into()),
    );
    *rig.agents.role.lock().unwrap() = "dispatcher".into();
    let binding = UsageBinding {
        project_id: "p1".into(),
        runtime_or_route_id: "rt".into(),
        opaque_source_binding: "source".into(),
        pool_model_associations: vec![],
        selected_at: std::time::UNIX_EPOCH,
        assigned_at: None,
        statuses: Default::default(),
        agent_id: Some("a1".into()),
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    };
    let read = NormalizedRead {
        windows: vec![NormalizedWindow {
            quota: QuotaIdentity {
                project_id: "p1".into(),
                runtime_or_route_id: "rt".into(),
                opaque_source_id: "source".into(),
                pool: "main".into(),
                window: "week".into(),
                model_scope: None,
            },
            used_percent: Some(42.0),
            remaining_percent: Some(58.0),
            reset_at_utc: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(86400)),
            reset_semantics: ResetSemantics::Unknown,
            basis: MeasurementBasis::Measured,
        }],
        completeness: ReadingCompleteness::Complete,
        missing: vec![],
        reason: None,
        stage: None,
    };
    wefton_usage::read_state::record_read(
        &wefton_usage::read_state::read_state(rig.state.clone()),
        &binding,
        &read,
        std::time::UNIX_EPOCH,
    )
    .unwrap();
    let mut roster_binding = binding;
    roster_binding.opaque_source_binding.clear();
    *rig.agents.bindings.lock().unwrap() = vec![roster_binding];
    let text = run(&rig, "run1", false);
    let resources = text
        .lines()
        .find(|line| line.starts_with("resources:"))
        .unwrap();
    assert!(!resources.contains("unknown"), "{text}");
    assert!(resources.contains("ram 12034/32000 MB free"), "{text}");
    assert!(
        text.contains("quota: rt used 42% reset 1970-01-02T00:00:00.000Z"),
        "{text}"
    );
}

#[test]
fn dispatcher_pack_similar_orders_top5_bm25() {
    let rig = rig();
    *rig.agents.role.lock().unwrap() = "dispatcher".into();
    for (id, description) in [
        ("t-sim-1", "assembled prompt alpha order"),
        ("t-sim-2", "assembled prompt alpha beta order"),
        ("t-sim-3", "assembled prompt beta order"),
        ("t-sim-4", "xylophone zebra quark"),
    ] {
        seed_closed_task(&rig, id, description);
    }
    let text = run(&rig, "run1", false);
    let lines = pack_field_lines(&text, "similar_orders");
    assert_eq!(lines.len(), 5, "note plus four orders: {text}");
    assert_eq!(lines[0], "(BM25 over closed tasks)", "{text}");
    for id in ["t-sim-1", "t-sim-2", "t-sim-3", "t-sim-4"] {
        assert!(
            lines[1..].iter().any(|line| line.starts_with(id)),
            "{id}: {text}"
        );
    }
    assert!(
        lines[1..]
            .iter()
            .any(|line| line.contains("first pass n/a") && line.contains("rework 0"))
    );
}

#[test]
fn dispatcher_pack_similar_orders_empty_is_none() {
    let dispatch = rig();
    *dispatch.agents.role.lock().unwrap() = "dispatcher".into();
    let text = run(&dispatch, "run1", false);
    assert!(text.contains("similar_orders: none"), "{text}");
    assert!(text.contains("leader: unknown"), "{text}");
    let plain = rig();
    let text = run(&plain, "run1", true);
    assert!(text.contains("similar_orders: none"), "{text}");
    assert!(!text.contains(" - related file,"), "{text}");
}

#[test]
fn dispatcher_pack_300_closed_tasks_stays_capped() {
    let rig = rig();
    *rig.agents.role.lock().unwrap() = "dispatcher".into();
    for i in 0..300 {
        seed_closed_task(
            &rig,
            &format!("t-cap-{i:03}"),
            &format!("assembled prompt filler order number {i}"),
        );
    }
    let text = run(&rig, "run1", false);
    let lines = pack_field_lines(&text, "similar_orders");
    assert_eq!(lines.len(), 6, "note plus top-5: {lines:?}");
    assert_eq!(lines[0], "(BM25 over closed tasks)");
    assert!(
        !text.contains("[pack truncated"),
        "caps hold: {}",
        text.len()
    );
}

#[test]
fn worker_pack_similar_orders_capped_at_3_and_related_files() {
    let rig = rig();
    for (id, description) in [
        ("t-w-1", "assembled prompt alpha order"),
        ("t-w-2", "assembled prompt beta order"),
        ("t-w-3", "assembled prompt gamma order"),
        ("t-w-4", "xylophone zebra quark"),
        ("t-w-5", "xylophone zebra quark quark"),
    ] {
        seed_closed_task(&rig, id, description);
    }
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            if let Some(JsonValue::Object(body)) = row.fields.get_mut("body") {
                body.insert(
                    "text".into(),
                    JsonValue::String(
                        "Fix crates/foo/bar.rs and docs/guide.md, ignore missing/nope.txt please"
                            .into(),
                    ),
                );
            }
            Ok(None)
        })
        .unwrap();
    rig.fs
        .probe_paths
        .lock()
        .unwrap()
        .insert("/fixture/work/crates/foo/bar.rs".into(), false);
    rig.fs
        .probe_paths
        .lock()
        .unwrap()
        .insert("/fixture/work/docs/guide.md".into(), false);
    rig.fs.files.lock().unwrap().insert(
        "/fixture/work/crates/foo/bar.rs".into(),
        b"bar body".to_vec(),
    );
    rig.fs
        .files
        .lock()
        .unwrap()
        .insert("/fixture/work/docs/guide.md".into(), b"guide body".to_vec());
    let text = run(&rig, "run1", true);
    let similar = pack_field_lines(&text, "similar_orders");
    assert_eq!(similar.len(), 4, "note plus up to 3: {text}");
    for id in ["t-w-1", "t-w-2", "t-w-3"] {
        assert!(
            similar[1..].iter().any(|line| line.starts_with(id)),
            "{id}: {text}"
        );
    }
    assert!(
        !similar[1..].iter().any(|line| line.starts_with("t-w-4")),
        "{text}"
    );
    assert!(
        !similar[1..].iter().any(|line| line.starts_with("t-w-5")),
        "{text}"
    );
    assert!(
        text.contains("crates/foo/bar.rs - related file, 8 bytes"),
        "{text}"
    );
    assert!(
        text.contains("docs/guide.md - related file, 10 bytes"),
        "{text}"
    );
    assert!(!text.contains("bar body"), "{text}");
    assert!(!text.contains("related_files:"), "{text}");
}

#[test]
fn worker_pack_probe_error_ends_file_resolution() {
    let rig = rig();
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            if let Some(JsonValue::Object(body)) = row.fields.get_mut("body") {
                body.insert(
                    "text".into(),
                    JsonValue::String("Fix crates/foo/bar.rs and docs/guide.md please".into()),
                );
            }
            Ok(None)
        })
        .unwrap();
    rig.fs
        .probe_paths
        .lock()
        .unwrap()
        .insert("/fixture/work/crates/foo/bar.rs".into(), false);
    rig.fs.files.lock().unwrap().insert(
        "/fixture/work/crates/foo/bar.rs".into(),
        b"bar body".to_vec(),
    );
    rig.fs
        .probe_errors
        .lock()
        .unwrap()
        .insert("/fixture/work/docs/guide.md".into());
    let text = run(&rig, "run1", true);
    assert!(
        text.contains("crates/foo/bar.rs - related file, 8 bytes"),
        "{text}"
    );
    assert!(!text.contains("docs/guide.md - related file"), "{text}");
}

#[test]
fn reviewer_pack_changed_files_for_diff_range() {
    let rig = review_rig();
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            if let Some(JsonValue::Object(body)) = row.fields.get_mut("body") {
                body.insert(
                    "changedFiles".into(),
                    JsonValue::Object(
                        [
                            (
                                "paths".into(),
                                JsonValue::Array(vec![
                                    JsonValue::String("crates/a.rs".into()),
                                    JsonValue::String("crates/b.rs".into()),
                                ]),
                            ),
                            ("count".into(), JsonValue::Number(JsonNumber::Unsigned(2))),
                        ]
                        .into(),
                    ),
                );
            }
            Ok(None)
        })
        .unwrap();
    let text = run(&rig, "run1", false);
    let changed = pack_field_lines(&text, "changed_files");
    assert_eq!(changed, vec!["crates/a.rs", "crates/b.rs"], "{text}");
    let clean = review_rig();
    let text = run(&clean, "run1", false);
    assert!(text.contains("changed_files: unknown"), "{text}");
}

#[test]
fn reviewer_pack_changed_files_record_count_marker() {
    let rig = review_rig();
    rig.state
        .project
        .update("messages", "m1", None, &mut |row| {
            if let Some(JsonValue::Object(body)) = row.fields.get_mut("body") {
                body.insert(
                    "changedFiles".into(),
                    JsonValue::Object(
                        [
                            (
                                "paths".into(),
                                JsonValue::Array(
                                    (0..25)
                                        .map(|i| JsonValue::String(format!("crates/f{i:02}.rs")))
                                        .collect(),
                                ),
                            ),
                            ("count".into(), JsonValue::Number(JsonNumber::Unsigned(100))),
                        ]
                        .into(),
                    ),
                );
            }
            Ok(None)
        })
        .unwrap();
    let text = run(&rig, "run1", false);
    let changed = pack_field_lines(&text, "changed_files");
    assert_eq!(changed.len(), 21, "{text}");
    assert_eq!(changed[20], "... (100 total)", "{text}");
}

#[test]
fn researcher_pack_tier_and_sources() {
    let seeded = rig();
    *seeded.agents.role.lock().unwrap() = "researcher".into();
    seeded
        .state
        .project
        .update("messages", "m1", None, &mut |row| {
            row.fields
                .insert("task_id".into(), JsonValue::String("t1".into()));
            Ok(None)
        })
        .unwrap();
    seeded
        .state
        .project
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".into(),
                fields: [("tier".into(), JsonValue::String("T2".into()))].into(),
            },
        )
        .unwrap();
    let text = run(&seeded, "run1", false);
    assert!(text.contains("review_tier: T2"), "{text}");
    assert!(
        text.contains("sources: network on; host read-only"),
        "{text}"
    );
    let plain = rig();
    *plain.agents.role.lock().unwrap() = "researcher".into();
    let text = run(&plain, "run1", false);
    assert!(text.contains("review_tier: unknown"), "{text}");
}

#[test]
fn every_role_pack_carries_sources_line() {
    for role in [
        "worker",
        "reviewer",
        "researcher",
        "dispatcher",
        "integrator",
    ] {
        let rig = if role == "reviewer" {
            review_rig()
        } else {
            rig()
        };
        *rig.agents.role.lock().unwrap() = role.into();
        let text = run(&rig, "run1", role == "worker");
        let fs = if role == "dispatcher" {
            "own dispatch pack read-only"
        } else {
            "host read-only"
        };
        assert!(
            text.contains(&format!("sources: network on; {fs}")),
            "{role}: {text}"
        );
    }
}

#[test]
fn dispatcher_pack_quota_per_runtime_and_leader() {
    use wefton_contracts::usage_records::{
        MeasurementBasis, QuotaIdentity, ReadingCompleteness, ResetSemantics, UsageBinding,
    };
    use wefton_usage::read_state::{read_state, record_read};
    use wefton_usage_rules::read_parse::{NormalizedRead, NormalizedWindow};
    let rig = rig();
    *rig.agents.role.lock().unwrap() = "dispatcher".into();
    *rig.agents.leader.lock().unwrap() = Some("lead-9".into());
    let mut paced = UsageBinding {
        project_id: "p1".into(),
        runtime_or_route_id: "rt-paced".into(),
        opaque_source_binding: String::new(),
        pool_model_associations: vec![],
        selected_at: std::time::UNIX_EPOCH,
        assigned_at: None,
        statuses: [("pace".into(), "on track".into())].into(),
        agent_id: Some("a1".into()),
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    };
    let read = NormalizedRead {
        windows: vec![NormalizedWindow {
            quota: QuotaIdentity {
                project_id: "p1".into(),
                runtime_or_route_id: "rt-paced".into(),
                opaque_source_id: "s".into(),
                pool: "main".into(),
                window: "week".into(),
                model_scope: None,
            },
            used_percent: Some(11.0),
            remaining_percent: Some(89.0),
            reset_at_utc: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(3600)),
            reset_semantics: ResetSemantics::Unknown,
            basis: MeasurementBasis::Measured,
        }],
        completeness: ReadingCompleteness::Complete,
        missing: vec![],
        reason: None,
        stage: None,
    };
    record_read(
        &read_state(rig.state.clone()),
        &paced,
        &read,
        std::time::UNIX_EPOCH,
    )
    .unwrap();
    paced.opaque_source_binding.clear();
    let bare = UsageBinding {
        project_id: "p1".into(),
        runtime_or_route_id: "rt-bare".into(),
        opaque_source_binding: String::new(),
        pool_model_associations: vec![],
        selected_at: std::time::UNIX_EPOCH,
        assigned_at: None,
        statuses: Default::default(),
        agent_id: Some("a1".into()),
        current_turn: None,
        latest_admitted_turn_start: None,
        configured: true,
    };
    *rig.agents.bindings.lock().unwrap() = vec![paced, bare];
    let text = run(&rig, "run1", false);
    let quota = pack_field_lines(&text, "quota");
    assert_eq!(
        quota,
        vec![
            "rt-bare unknown",
            "rt-paced used 11% reset 1970-01-01T01:00:00.000Z pace on track"
        ],
        "{text}"
    );
    assert!(text.contains("leader: lead-9"), "{text}");
}

#[test]
fn pi_pack_sources_off_under_full_network() {
    for role in [
        "worker",
        "reviewer",
        "researcher",
        "dispatcher",
        "integrator",
    ] {
        let rig = if role == "reviewer" {
            review_rig_for_runtime("pi.pi")
        } else {
            rig_for_runtime("pi.pi")
        };
        *rig.agents.role.lock().unwrap() = role.into();
        *rig.limits.lock().unwrap() = JsonValue::Object(
            [(
                "sandbox".into(),
                JsonValue::Object([("network".into(), JsonValue::String("full".into()))].into()),
            )]
            .into(),
        );
        let text = run(&rig, "run1", role == "worker");
        let fs = if role == "dispatcher" {
            "own dispatch pack read-only"
        } else {
            "host read-only"
        };
        assert!(
            text.contains(&format!(
                "sources: network off (this runtime runs fully offline); {fs}"
            )),
            "{role}: {text}"
        );
    }
}

#[test]
fn dispatcher_pack_resources_fresh_per_turn() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let rig = build_rig_with_resource_provider(
        false,
        false,
        Arc::new(move || {
            format!(
                "sample {}",
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
            )
        }),
    );
    *rig.agents.role.lock().unwrap() = "dispatcher".into();
    let first = run(&rig, "run1", false);
    assert!(first.contains("resources: sample 1"), "{first}");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    rig.routed.store(false, std::sync::atomic::Ordering::SeqCst);
    let second = run(&rig, "run2", false);
    assert!(second.contains("resources: sample 2"), "{second}");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[test]
fn worker_pack_names_available_cli_and_precheck_with_no_extra_bytes() {
    let rig = rig();
    let text = run(&rig, "run1", true);
    let line = text
        .lines()
        .find(|line| line.starts_with("precheck:"))
        .unwrap();
    assert!(line.contains("wefton task precheck"), "{line}");
    for verb in [
        "show",
        "precheck",
        "report",
        "context",
        "memory",
        "agent-role",
    ] {
        assert!(line.contains(verb), "{verb}: {line}");
    }
    let old = "precheck: commit cleanly and run `wefton task precheck <task-id>` with the assigned task ID before `TASK_REPORT <id>: COMPLETE tip=<sha>` or `wefton task report`";
    assert!(
        line.len() <= old.len(),
        "the pack note stays within its old size: {line}"
    );
}
