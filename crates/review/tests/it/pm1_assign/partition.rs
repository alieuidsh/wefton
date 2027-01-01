use super::*;

#[test]
fn a_failed_part_keeps_the_whole_review_failed_in_both_orders() {
    use wefton_feature_ports::review::ReviewService;
    for failed_first in [true, false] {
        let fx = fixture(
            Some("require"),
            &[("rev-x", "anthropic"), ("rev-y", "google")],
        );
        let assignments = vec![
            obj(vec![
                ("part", s("p1")),
                ("area", s("docs")),
                ("reviewer", s("rev-x")),
                ("files", JsonValue::Array(vec![s("docs/a")])),
            ]),
            obj(vec![
                ("part", s("p2")),
                ("area", s("src")),
                ("reviewer", s("rev-y")),
                ("files", JsonValue::Array(vec![s("src/b")])),
            ]),
        ];
        fx.coordinator
            .assign_partitioned_review(TASK, LEAD, &assignments)
            .unwrap();
        // The in-memory fixture bypasses the report's coverage discovery.
        fx.ports
            .store
            .update("tasks", TASK, None, &mut |row| {
                row.fields.insert(
                    "reviewPartsFiles".into(),
                    JsonValue::Array(vec![s("docs/a"), s("src/b")]),
                );
                let Some(JsonValue::Object(parts)) = row.fields.get_mut("reviewParts") else {
                    panic!("parts")
                };
                let Some(JsonValue::Object(first)) = parts.get_mut("p1") else {
                    panic!("first part")
                };
                first.insert("overall".into(), JsonValue::Bool(true));
                Ok(Some(row.clone()))
            })
            .unwrap();
        assert!(
            wefton_feature_ports::review_freshness::coverage_complete(&task(&fx).fields),
            "{:?}",
            task(&fx).fields
        );
        let JsonValue::Object(parts) = field(&task(&fx), "reviewParts") else {
            panic!("parts")
        };
        let request = |part: &str| match &parts[part] {
            JsonValue::Object(fields) => match &fields["request"] {
                JsonValue::String(id) => id.clone(),
                _ => panic!("request id"),
            },
            _ => panic!("part"),
        };
        let first = request("p1");
        let oid = field(&task(&fx), "reviewPartsOid");
        for part in ["p1", "p2"] {
            let JsonValue::Object(entry) = &parts[part] else {
                panic!("part")
            };
            fx.ports
                .store
                .update("messages", &request(part), None, &mut |row| {
                    let Some(JsonValue::Object(body)) = row.fields.get_mut("body") else {
                        panic!("body")
                    };
                    for (name, key) in [
                        ("reviewPart", None),
                        ("reviewOid", None),
                        ("reviewArea", Some("area")),
                        ("reviewFiles", Some("files")),
                        ("reviewRunId", Some("runId")),
                        ("reviewOverall", Some("overall")),
                    ] {
                        let value = match name {
                            "reviewPart" => Some(s(part)),
                            "reviewOid" => Some(oid.clone()),
                            _ => key.and_then(|key| entry.get(key).cloned()),
                        };
                        if let Some(value) = value {
                            body.insert(name.into(), value);
                        } else {
                            body.remove(name);
                        }
                    }
                    Ok(Some(row.clone()))
                })
                .unwrap();
        }
        fx.ports
            .store
            .update("messages", &first, None, &mut |row| {
                let Some(JsonValue::Object(body)) = row.fields.get_mut("body") else {
                    panic!("body")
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
            .unwrap();
        let record = |who: &str, verdict: &str, summary: &str, request: &str| {
            fx.coordinator
                .record_review(
                    TASK,
                    &format!("agent:{who}"),
                    who,
                    verdict,
                    Some(summary),
                    Some(request),
                )
                .unwrap()
        };
        let reason = "Finding: docs/a:1 | should | what: follow up\nCHECK docs: exit 0";
        let second = request("p2");
        if failed_first {
            record("rev-x", "FAIL", reason, &first);
            record("rev-x", "FAIL", reason, &first);
            record("rev-y", "PASS", "fine\nCHECK src: exit 0", &second);
        } else {
            record("rev-y", "PASS", "fine\nCHECK src: exit 0", &second);
            record("rev-y", "PASS", "fine\nCHECK src: exit 0", &second);
            record("rev-x", "FAIL", reason, &first);
        }
        let JsonValue::Array(reviews) = field(&task(&fx), "reviews") else {
            panic!("reviews")
        };
        assert_eq!(reviews.len(), 1);
        let JsonValue::Object(review) = &reviews[0] else {
            panic!("review")
        };
        assert_eq!(review.get("countedAsPass"), Some(&JsonValue::Bool(false)));
        assert_eq!(review.get("verdict"), Some(&s("FAIL")));
        assert_eq!(review.get("entrySource"), Some(&s("parts")));
        let Some(JsonValue::Object(parts)) = review.get("partEvidence") else {
            panic!("missing part evidence")
        };
        for (id, expected) in [("p1", "FAIL"), ("p2", "PASS")] {
            let JsonValue::Object(part) = &parts[id] else {
                panic!("missing part")
            };
            assert_eq!(part.get("verdict"), Some(&s(expected)));
            assert_eq!(part.get("entrySource"), Some(&s("runner")));
        }
    }
}
#[test]
fn partitioned_assignment_binds_before_dispatch_and_retries() {
    use wefton_feature_ports::review::ReviewService;
    let fx = fixture(
        Some("require"),
        &[("rev-x", "anthropic"), ("rev-y", "google")],
    );
    fx.messages
        .require_part_binding
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let assignments = vec![
        obj(vec![
            ("part", s("p1")),
            ("area", s("docs")),
            ("reviewer", s("rev-x")),
            ("files", JsonValue::Array(vec![s("docs/a")])),
        ]),
        obj(vec![
            ("part", s("p2")),
            ("area", s("src")),
            ("reviewer", s("rev-y")),
            ("files", JsonValue::Array(vec![s("src/b")])),
        ]),
    ];
    fx.coordinator
        .assign_partitioned_review(TASK, LEAD, &assignments)
        .unwrap();
    let first = fx.ports.store.list("messages", &|_| true).unwrap();
    assert_eq!(first.len(), 2);
    fx.coordinator
        .assign_partitioned_review(TASK, LEAD, &assignments)
        .unwrap();
    let retried = fx.ports.store.list("messages", &|_| true).unwrap();
    assert_eq!(retried.len(), 2);
}

#[test]
fn partitioned_assignment_recovers_failed_second_dispatch() {
    use wefton_feature_ports::review::ReviewService;
    let fx = fixture(
        Some("require"),
        &[("rev-x", "anthropic"), ("rev-y", "google")],
    );
    // The report owns discovery. This in-memory fixture bypasses report_task.
    let report = task(&fx);
    fx.ports
        .store
        .insert(
            "review-part-dispatch-pending",
            &InsertRecord {
                id: TASK.into(),
                fields: [
                    ("taskId".into(), s(TASK)),
                    ("projectId".into(), s(PROJECT)),
                    ("assignee".into(), report.fields["assignee"].clone()),
                    (
                        "reportRevision".into(),
                        report.fields["reportRevision"].clone(),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    fx.messages
        .require_part_binding
        .store(true, std::sync::atomic::Ordering::SeqCst);
    fx.messages
        .fail_at_send
        .store(2, std::sync::atomic::Ordering::SeqCst);
    let assignments = vec![
        obj(vec![
            ("part", s("p1")),
            ("area", s("docs")),
            ("reviewer", s("rev-x")),
            ("files", JsonValue::Array(vec![s("docs/a")])),
        ]),
        obj(vec![
            ("part", s("p2")),
            ("area", s("src")),
            ("reviewer", s("rev-y")),
            ("files", JsonValue::Array(vec![s("src/b")])),
        ]),
    ];
    assert!(
        fx.coordinator
            .assign_partitioned_review(TASK, LEAD, &assignments)
            .is_err()
    );
    assert!(
        fx.ports
            .store
            .list("messages", &|_| true)
            .unwrap()
            .is_empty(),
        "all parts are asked or none"
    );
    assert!(
        fx.ports
            .store
            .get("review-part-dispatch-pending", TASK)
            .unwrap()
            .is_some(),
        "the runner needs durable evidence to rediscover the interrupted dispatch"
    );
    fx.coordinator
        .assign_partitioned_review(TASK, LEAD, &assignments)
        .unwrap();
    assert_eq!(fx.ports.store.list("messages", &|_| true).unwrap().len(), 2);
    assert!(
        fx.ports
            .store
            .get("review-part-dispatch-pending", TASK)
            .unwrap()
            .is_none()
    );
}

#[test]
fn partitioned_assignment_stops_if_report_revision_changes() {
    use wefton_feature_ports::review::ReviewService;
    let fx = fixture(
        Some("require"),
        &[("rev-x", "anthropic"), ("rev-y", "google")],
    );
    fx.messages
        .bump_revision_after_first
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let assignments = vec![
        obj(vec![
            ("part", s("p1")),
            ("area", s("docs")),
            ("reviewer", s("rev-x")),
            ("files", JsonValue::Array(vec![s("docs/a")])),
        ]),
        obj(vec![
            ("part", s("p2")),
            ("area", s("src")),
            ("reviewer", s("rev-y")),
            ("files", JsonValue::Array(vec![s("src/b")])),
        ]),
    ];
    assert!(
        fx.coordinator
            .assign_partitioned_review(TASK, LEAD, &assignments)
            .is_err()
    );
    assert!(
        fx.ports
            .store
            .list("messages", &|_| true)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn partitioned_retry_rejects_changed_scope() {
    use wefton_feature_ports::review::ReviewService;
    let fx = fixture(
        Some("require"),
        &[("rev-x", "anthropic"), ("rev-y", "google")],
    );
    let assignments = vec![
        obj(vec![
            ("part", s("p1")),
            ("area", s("docs")),
            ("reviewer", s("rev-x")),
            ("files", JsonValue::Array(vec![s("docs/a")])),
        ]),
        obj(vec![
            ("part", s("p2")),
            ("area", s("src")),
            ("reviewer", s("rev-y")),
            ("files", JsonValue::Array(vec![s("src/b")])),
        ]),
    ];
    fx.coordinator
        .assign_partitioned_review(TASK, LEAD, &assignments)
        .unwrap();
    let changed = vec![
        obj(vec![
            ("part", s("p1")),
            ("area", s("docs")),
            ("reviewer", s("rev-x")),
        ]),
        assignments[1].clone(),
    ];
    assert!(
        fx.coordinator
            .assign_partitioned_review(TASK, LEAD, &changed)
            .is_err()
    );
}

#[test]
fn partitioned_assignment_refuses_unauthorized_actor_without_manifest() {
    use wefton_feature_ports::review::ReviewService;
    let fx = fixture(
        Some("require"),
        &[("rev-x", "anthropic"), ("rev-y", "google")],
    );
    let assignments = vec![
        obj(vec![
            ("part", s("p1")),
            ("area", s("docs")),
            ("reviewer", s("rev-x")),
        ]),
        obj(vec![
            ("part", s("p2")),
            ("area", s("src")),
            ("reviewer", s("rev-y")),
        ]),
    ];
    assert!(
        fx.coordinator
            .assign_partitioned_review(TASK, "agent:rev-x", &assignments)
            .is_err()
    );
    assert!(!task(&fx).fields.contains_key("reviewParts"));
}

#[test]
fn partitioned_assignment_refuses_same_vendor_before_manifest() {
    use wefton_feature_ports::review::ReviewService;
    let fx = fixture(None, &[("rev-x", "openai"), ("rev-y", "anthropic")]);
    let assignments = vec![
        obj(vec![
            ("part", s("p1")),
            ("area", s("docs")),
            ("reviewer", s("rev-x")),
            ("files", JsonValue::Array(vec![s("docs/a")])),
        ]),
        obj(vec![
            ("part", s("p2")),
            ("area", s("src")),
            ("reviewer", s("rev-y")),
            ("files", JsonValue::Array(vec![s("src/b")])),
        ]),
    ];
    assert!(
        fx.coordinator
            .assign_partitioned_review(TASK, LEAD, &assignments)
            .is_err()
    );
    assert!(!task(&fx).fields.contains_key("reviewParts"));
}

#[test]
fn partitioned_review_request_includes_every_scoped_file() {
    use wefton_feature_ports::review::ReviewService;
    let fx = fixture(
        Some("require"),
        &[("rev-x", "anthropic"), ("rev-y", "google")],
    );
    let files: Vec<JsonValue> = (0..11)
        .map(|i| s(&format!("docs/file-{i:02}.md")))
        .collect();
    let assignments = vec![
        obj(vec![
            ("part", s("p1")),
            ("area", s("docs")),
            ("reviewer", s("rev-x")),
            ("files", JsonValue::Array(files)),
        ]),
        obj(vec![
            ("part", s("p2")),
            ("area", s("src")),
            ("reviewer", s("rev-y")),
            ("files", JsonValue::Array(vec![s("src/b")])),
        ]),
    ];
    fx.coordinator
        .assign_partitioned_review(TASK, LEAD, &assignments)
        .unwrap();
    let messages = fx
        .ports
        .store
        .list("messages", &|row| row.fields.get("to") == Some(&s("rev-x")))
        .unwrap();
    let Some(JsonValue::Object(body)) = messages[0].fields.get("body") else {
        panic!("body")
    };
    let Some(JsonValue::String(text)) = body.get("text") else {
        panic!("text")
    };
    assert!(
        text.contains("docs/file-10.md"),
        "last scoped file missing from reviewer request"
    );
}

#[test]
fn partitioned_unrepresentable_scope_holds_before_assignment() {
    use wefton_feature_ports::review::ReviewService;
    let fx = fixture(
        Some("require"),
        &[("rev-x", "anthropic"), ("rev-y", "google")],
    );
    let files: Vec<JsonValue> = (0..200)
        .map(|i| s(&format!("docs/{}-{i:03}.md", "x".repeat(40))))
        .collect();
    let assignments = vec![
        obj(vec![
            ("part", s("p1")),
            ("area", s("docs")),
            ("reviewer", s("rev-x")),
            ("files", JsonValue::Array(files)),
        ]),
        obj(vec![
            ("part", s("p2")),
            ("area", s("src")),
            ("reviewer", s("rev-y")),
            ("files", JsonValue::Array(vec![s("src/b")])),
        ]),
    ];
    let error = fx
        .coordinator
        .assign_partitioned_review(TASK, LEAD, &assignments)
        .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&s("review_scope_incomplete"))
    );
    assert!(!task(&fx).fields.contains_key("reviewParts"));
    assert!(
        fx.ports
            .store
            .list("messages", &|_| true)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn mixed_host_and_runner_parts_aggregate_to_host() {
    use wefton_feature_ports::review::ReviewService;
    let fx = fixture(
        Some("require"),
        &[("rev-x", "anthropic"), ("rev-y", "google")],
    );
    let assignments = vec![
        obj(vec![
            ("part", s("p1")),
            ("area", s("docs")),
            ("reviewer", s("rev-x")),
            ("files", JsonValue::Array(vec![s("docs/a")])),
        ]),
        obj(vec![
            ("part", s("p2")),
            ("area", s("src")),
            ("reviewer", s("rev-y")),
            ("files", JsonValue::Array(vec![s("src/b")])),
        ]),
    ];
    fx.coordinator
        .assign_partitioned_review(TASK, LEAD, &assignments)
        .unwrap();
    // The in-memory fixture bypasses the report's coverage discovery.
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert(
                "reviewPartsFiles".into(),
                JsonValue::Array(vec![s("docs/a"), s("src/b")]),
            );
            let Some(JsonValue::Object(parts)) = row.fields.get_mut("reviewParts") else {
                panic!("parts")
            };
            let Some(JsonValue::Object(first)) = parts.get_mut("p1") else {
                panic!("first part")
            };
            first.insert("overall".into(), JsonValue::Bool(true));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let JsonValue::Object(parts) = field(&task(&fx), "reviewParts") else {
        panic!("parts")
    };
    let request = |part: &str| match &parts[part] {
        JsonValue::Object(fields) => match &fields["request"] {
            JsonValue::String(id) => id.clone(),
            _ => panic!("request id"),
        },
        _ => panic!("part"),
    };
    let first = request("p1");
    let second = request("p2");
    let oid = field(&task(&fx), "reviewPartsOid");
    for part in ["p1", "p2"] {
        let JsonValue::Object(entry) = &parts[part] else {
            panic!("part")
        };
        fx.ports
            .store
            .update("messages", &request(part), None, &mut |row| {
                let Some(JsonValue::Object(body)) = row.fields.get_mut("body") else {
                    panic!("body")
                };
                for (name, key) in [
                    ("reviewPart", None),
                    ("reviewOid", None),
                    ("reviewArea", Some("area")),
                    ("reviewFiles", Some("files")),
                    ("reviewRunId", Some("runId")),
                    ("reviewOverall", Some("overall")),
                ] {
                    let value = match name {
                        "reviewPart" => Some(s(part)),
                        "reviewOid" => Some(oid.clone()),
                        _ => key.and_then(|key| entry.get(key).cloned()),
                    };
                    if let Some(value) = value {
                        body.insert(name.into(), value);
                    } else {
                        body.remove(name);
                    }
                }
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
    fx.coordinator
        .record_review(
            TASK,
            "agent:rev-x",
            "rev-x",
            "PASS",
            Some("fine\nCHECK docs: exit 0"),
            Some(&first),
        )
        .unwrap();
    // One part entered on the host, the rest through the runner: the
    // settled batch keeps the host channel. (Runner and agent both read
    // as non-host to the aggregation.)
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            let Some(JsonValue::Object(verdicts)) = row.fields.get_mut("reviewPartVerdicts") else {
                panic!("part verdicts: {:?}", row.fields.get("reviewPartVerdicts"))
            };
            let Some(JsonValue::Object(part)) = verdicts.get_mut("p1") else {
                panic!("p1 verdict: {verdicts:?}")
            };
            part.insert("entrySource".into(), s("host"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    fx.coordinator
        .record_review(
            TASK,
            "agent:rev-y",
            "rev-y",
            "PASS",
            Some("fine\nCHECK src: exit 0"),
            Some(&second),
        )
        .unwrap();
    let JsonValue::Array(reviews) = field(&task(&fx), "reviews") else {
        panic!("reviews")
    };
    assert_eq!(reviews.len(), 1);
    let JsonValue::Object(review) = &reviews[0] else {
        panic!("review")
    };
    assert_eq!(review.get("entrySource"), Some(&s("host")));
    let stored = task(&fx);
    let Some(JsonValue::Object(verdicts)) = stored.fields.get("reviewPartVerdicts") else {
        panic!("stored verdicts")
    };
    let JsonValue::Object(p1) = &verdicts["p1"] else {
        panic!("stored p1")
    };
    let JsonValue::Object(p2) = &verdicts["p2"] else {
        panic!("stored p2")
    };
    assert_eq!(p1.get("entrySource"), Some(&s("host")));
    assert_eq!(p2.get("entrySource"), Some(&s("runner")));
}

#[test]
fn changed_facts_replay_from_another_channel_conflicts_once_settled() {
    use wefton_feature_ports::review::ReviewService;
    let fx = fixture(
        Some("require"),
        &[("rev-x", "anthropic"), ("rev-y", "google")],
    );
    let assignments = vec![
        obj(vec![
            ("part", s("p1")),
            ("area", s("docs")),
            ("reviewer", s("rev-x")),
            ("files", JsonValue::Array(vec![s("docs/a")])),
        ]),
        obj(vec![
            ("part", s("p2")),
            ("area", s("src")),
            ("reviewer", s("rev-y")),
            ("files", JsonValue::Array(vec![s("src/b")])),
        ]),
    ];
    fx.coordinator
        .assign_partitioned_review(TASK, LEAD, &assignments)
        .unwrap();
    // The in-memory fixture bypasses the report's coverage discovery.
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert(
                "reviewPartsFiles".into(),
                JsonValue::Array(vec![s("docs/a"), s("src/b")]),
            );
            let Some(JsonValue::Object(parts)) = row.fields.get_mut("reviewParts") else {
                panic!("parts")
            };
            let Some(JsonValue::Object(first)) = parts.get_mut("p1") else {
                panic!("first part")
            };
            first.insert("overall".into(), JsonValue::Bool(true));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let JsonValue::Object(parts) = field(&task(&fx), "reviewParts") else {
        panic!("parts")
    };
    let request = |part: &str| match &parts[part] {
        JsonValue::Object(fields) => match &fields["request"] {
            JsonValue::String(id) => id.clone(),
            _ => panic!("request id"),
        },
        _ => panic!("part"),
    };
    let first = request("p1");
    let second = request("p2");
    let oid = field(&task(&fx), "reviewPartsOid");
    for part in ["p1", "p2"] {
        let JsonValue::Object(entry) = &parts[part] else {
            panic!("part")
        };
        fx.ports
            .store
            .update("messages", &request(part), None, &mut |row| {
                let Some(JsonValue::Object(body)) = row.fields.get_mut("body") else {
                    panic!("body")
                };
                for (name, key) in [
                    ("reviewPart", None),
                    ("reviewOid", None),
                    ("reviewArea", Some("area")),
                    ("reviewFiles", Some("files")),
                    ("reviewRunId", Some("runId")),
                    ("reviewOverall", Some("overall")),
                ] {
                    let value = match name {
                        "reviewPart" => Some(s(part)),
                        "reviewOid" => Some(oid.clone()),
                        _ => key.and_then(|key| entry.get(key).cloned()),
                    };
                    if let Some(value) = value {
                        body.insert(name.into(), value);
                    } else {
                        body.remove(name);
                    }
                }
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
    fx.coordinator
        .record_review(
            TASK,
            "agent:rev-x",
            "rev-x",
            "PASS",
            Some("fine\nCHECK docs: exit 0"),
            Some(&first),
        )
        .unwrap();
    // The original verdict entered on the host; the replay below arrives
    // through the runner with amended words.
    fx.ports
        .store
        .update("tasks", TASK, None, &mut |row| {
            let Some(JsonValue::Object(verdicts)) = row.fields.get_mut("reviewPartVerdicts") else {
                panic!("part verdicts")
            };
            let Some(JsonValue::Object(part)) = verdicts.get_mut("p1") else {
                panic!("p1 verdict")
            };
            part.insert("entrySource".into(), s("host"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    // Identical facts replay through the runner with their original source.
    let before = field(&task(&fx), "reviewPartVerdicts");
    fx.coordinator
        .record_review(
            TASK,
            "agent:rev-x",
            "rev-x",
            "PASS",
            Some("fine\nCHECK docs: exit 0"),
            Some(&first),
        )
        .expect("identical replay");
    assert_eq!(field(&task(&fx), "reviewPartVerdicts"), before);
    fx.coordinator
        .record_review(
            TASK,
            "agent:rev-y",
            "rev-y",
            "PASS",
            Some("fine\nCHECK src: exit 0"),
            Some(&second),
        )
        .unwrap();
    let JsonValue::Array(reviews) = field(&task(&fx), "reviews") else {
        panic!("reviews")
    };
    assert_eq!(reviews.len(), 1);
    let error = fx
        .coordinator
        .record_review(
            TASK,
            "agent:rev-x",
            "rev-x",
            "PASS",
            Some("amended words\nCHECK docs: exit 0"),
            Some(&first),
        )
        .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&s("review_parts_conflict"))
    );
    // The settled verdict stands as it was entered on the host.
    let stored = task(&fx);
    let Some(JsonValue::Object(verdicts)) = stored.fields.get("reviewPartVerdicts") else {
        panic!("stored verdicts")
    };
    let JsonValue::Object(p1) = &verdicts["p1"] else {
        panic!("stored p1")
    };
    assert_eq!(p1.get("entrySource"), Some(&s("host")));
    assert_eq!(p1.get("summary"), Some(&s("fine\nCHECK docs: exit 0")));
}

#[test]
fn partition_refuses_option_and_control_in_commit_names_even_when_equal() {
    use wefton_feature_ports::review::ReviewService;
    let fx = fixture(Some("off"), &[]);
    for name in ["--stat", "abc\ndef"] {
        fx.ports
            .store
            .update("tasks", TASK, None, &mut |row| {
                row.fields.insert("assignedBase".into(), s(name));
                row.fields.insert("tip".into(), s(name));
                Ok(Some(row.clone()))
            })
            .unwrap();
        let scope = fx.coordinator.review_partition_scope(TASK, 0).unwrap();
        assert_eq!(
            scope_field(&scope, "reason"),
            Some(&s("review_scope_incomplete"))
        );
    }
}
