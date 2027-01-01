use super::*;

fn saved_findings() -> Vec<serde_json::Value> {
    serde_json::from_str(include_str!("fixtures/split-findings.json")).unwrap()
}

fn record_finding(
    dir: &Path,
    reviewer: &str,
    request: &str,
    verdict: &str,
    finding: &serde_json::Value,
) -> crate::harness::ext::CliOutput {
    record_finding_with_fault(dir, reviewer, request, verdict, finding, false)
}

fn record_finding_with_fault(
    dir: &Path,
    reviewer: &str,
    request: &str,
    verdict: &str,
    finding: &serde_json::Value,
    fault: bool,
) -> crate::harness::ext::CliOutput {
    let path = dir.join(format!("{reviewer}-finding.json"));
    std::fs::write(
        &path,
        serde_json::to_vec(&serde_json::json!([{
            "class": finding["root_cause_class"], "severity": finding["severity"],
            "fault": finding["fault"], "text": finding["text"],
            "evidence": finding["evidence_ref"]
        }]))
        .unwrap(),
    )
    .unwrap();
    let actor = format!("agent:{reviewer}");
    let args = [
        "review",
        "record",
        TASK_PASS,
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--reviewer",
        reviewer,
        "--request",
        request,
        "--verdict",
        verdict,
        "--summary",
        "reviewed",
        "--findings-file",
        path.to_str().unwrap(),
    ];
    #[cfg(feature = "test-runtime")]
    if fault {
        return run_with_env(dir, &args, &[("WEFTON_TEST_PART_AGGREGATE_FAULT", "1")]);
    }
    assert!(!fault);
    run(dir, &args)
}

#[test]
fn split_findings_reject_missing_evidence_before_storing_the_part() {
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let ra = a["review_request"]["message_id"].as_str().unwrap();
    let mut finding = saved_findings().remove(0);
    finding["evidence_ref"] = serde_json::json!(" ");
    let out = record_finding(dir, REVIEWER_A, ra, "PASS", &finding);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("evidence_ref"));
    let task = project_store(dir).get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(
        !matches!(task.fields.get("reviewPartVerdicts"), Some(JsonValue::Object(parts)) if parts.contains_key("p1"))
    );
    finding["evidence_ref"] = saved_findings()[0]["evidence_ref"].clone();
    let out = record_finding(dir, REVIEWER_A, ra, "PASS", &finding);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn split_findings_refused_part_repair_keeps_the_submitted_tip_pass() {
    let root = temp_root();
    let dir = root.path();
    let worker = seed_reviewable_project(dir);
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let ra = a["review_request"]["message_id"].as_str().unwrap();
    let rb = b["review_request"]["message_id"].as_str().unwrap();
    let copy = Path::new(a["reviewCopy"]["dir"].as_str().unwrap());
    // A refused proposal changes no submitted code: its original PASS stands.
    std::fs::write(copy.join("docs/a.txt"), b"repaired\0content").unwrap();
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        ra,
        "repaired\nCHECK unit: exit 0\nFinding: docs/a.txt:1 | should | what: first remark",
    );
    let result = record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_B,
        "PASS",
        rb,
        "lib passed\nFinding: lib/b.txt:1 | should | what: second remark",
    );
    assert_eq!(result["recorded_review"]["verdict"], "PASS");
    let store = project_store(dir);
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(wefton_feature_ports::review_freshness::selected_pass(&task.fields).is_some());
    assert!(!wefton_feature_ports::review_freshness::repair_confirmation_pending(&task.fields));
    assert!(!task.fields.contains_key("repairCommit"));
    let JsonValue::Object(parts) = &task.fields["reviewPartVerdicts"] else {
        panic!("parts")
    };
    for part in parts.values() {
        let JsonValue::Object(p) = part else {
            panic!("part")
        };
        assert_eq!(p["verdict"], text("PASS"));
    }
    let JsonValue::Array(reviews) = &task.fields["reviews"] else {
        panic!("reviews")
    };
    let JsonValue::Object(joined) = &reviews[0] else {
        panic!("review")
    };
    assert_eq!(joined["outcome"], text("pass_repair_refused"));
    assert_eq!(joined["repairRefused"], text("binary"));
    assert!(!joined.contains_key("repair"));
    let events = store.list("quality-events", &|_| true).unwrap();
    assert!(matches!(&events[0].fields["findings"], JsonValue::Array(f) if f.len() == 2));
    assert_eq!(
        std::fs::read_to_string(worker.join("docs/a.txt")).unwrap(),
        "area docs v1"
    );
    let JsonValue::String(tip) = &task.fields["tip"] else {
        panic!("tip")
    };
    assert_eq!(
        wefton_feature_ports::review_freshness::compare(&task.fields, Some(tip)).state(),
        "fresh"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn split_findings_one_taken_part_repair_waits_for_approval_of_its_tip() {
    let root = temp_root();
    let dir = root.path();
    let worker = seed_reviewable_project(dir);
    let head = || {
        String::from_utf8(
            wefton_testkit::git::command()
                .current_dir(&worker)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_owned()
    };
    let base = head();
    std::fs::write(worker.join("docs/a.txt"), "submitted docs\n").unwrap();
    git_commit(&worker, "submitted");
    let submitted = head();
    let store = project_store(dir);
    store
        .update("tasks", TASK_PASS, None, &mut |row| {
            row.fields.insert("assignedBase".into(), text(&base));
            row.fields.insert("tip".into(), text(&submitted));
            Ok(None)
        })
        .unwrap();
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let copy = Path::new(a["reviewCopy"]["dir"].as_str().unwrap());
    std::fs::write(copy.join("docs/a.txt"), "taken repair\n").unwrap();
    let other_copy = Path::new(b["reviewCopy"]["dir"].as_str().unwrap());
    // Refusing the other proposal must not discard this part's taken repair.
    std::fs::write(other_copy.join("lib/b.txt"), b"refused\0proposal").unwrap();
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        a["review_request"]["message_id"].as_str().unwrap(),
        "repair docs\nCHECK unit: exit 0",
    );
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_B,
        "PASS",
        b["review_request"]["message_id"].as_str().unwrap(),
        "lib proposal\nCHECK unit: exit 0",
    );
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(wefton_feature_ports::review_freshness::repair_confirmation_pending(&task.fields));
    assert!(wefton_feature_ports::review_freshness::selected_pass(&task.fields).is_none());
    let JsonValue::String(repaired) = &task.fields["repairCommit"] else {
        panic!("repair commit")
    };
    assert_ne!(repaired, &submitted);
    let output = wefton_testkit::git::command()
        .current_dir(&worker)
        .args(["show", &format!("{repaired}:docs/a.txt")])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"taken repair\n");
    assert_eq!(head(), submitted);
    let JsonValue::Object(parts) = &task.fields["reviewPartVerdicts"] else {
        panic!("parts")
    };
    for part in parts.values() {
        let JsonValue::Object(part) = part else {
            panic!("part")
        };
        assert_eq!(part["reviewedOid"], text(&submitted));
        assert_eq!(part["verdict"], text("PASS"));
    }
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn split_findings_restart_joins_complete_legacy_parts() {
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let ra = a["review_request"]["message_id"].as_str().unwrap();
    let rb = b["review_request"]["message_id"].as_str().unwrap();
    let findings = saved_findings();
    assert!(
        record_finding(dir, REVIEWER_A, ra, "PASS", &findings[0])
            .status
            .success()
    );
    assert!(
        !record_finding_with_fault(dir, REVIEWER_B, rb, "PASS", &findings[1], true)
            .status
            .success()
    );
    let store = project_store(dir);
    store
        .update("tasks", TASK_PASS, None, &mut |row| {
            let JsonValue::Object(parts) = row.fields.get_mut("reviewPartVerdicts").unwrap() else {
                panic!("parts")
            };
            // Older records have full findings beside a summary cut mid-row.
            // Restart must replay the stored findings without parsing that row.
            let JsonValue::Object(second) = parts.get_mut("p2").unwrap() else {
                panic!("p2")
            };
            second.insert(
                "summary".into(),
                text("Finding: b.rs:2 | should | what: truncated summary"),
            );
            Ok(None)
        })
        .unwrap();
    let before = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(!has_published_review(&before));
    for _ in 0..2 {
        successful(dir, ONE_ROUND);
    }
    let after = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(has_published_review(&after));
    let JsonValue::Array(reviews) = &after.fields["reviews"] else {
        panic!("reviews")
    };
    let JsonValue::Object(review) = &reviews[0] else {
        panic!("review")
    };
    assert_eq!(review["verdict"], text("PASS"));
    assert!(!review.contains_key("repairRefused"));
    assert_eq!(
        before.fields["reviewPartVerdicts"],
        after.fields["reviewPartVerdicts"]
    );
    let events = store.list("quality-events", &|_| true).unwrap();
    let JsonValue::Array(kept) = &events[0].fields["findings"] else {
        panic!("findings")
    };
    assert_eq!(kept.len(), 2);
    assert_eq!(runs_for_task_reviewer(&store, TASK_PASS, REVIEWER_A), 1);
    assert_eq!(runs_for_task_reviewer(&store, TASK_PASS, REVIEWER_B), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn split_findings_pass_and_fail_keep_every_remark() {
    for second_verdict in ["PASS", "FAIL"] {
        let root = temp_root();
        let dir = root.path();
        let original = seed_reviewable_project(dir);
        let worktree = dir.join("worktrees").join(PROJECT).join("worker");
        std::fs::create_dir_all(worktree.parent().unwrap()).unwrap();
        std::fs::rename(original, &worktree).unwrap();
        git(&worktree, &["branch", "-m", "wefton/worker"]);
        let oid = || {
            let out = Command::new("git")
                .current_dir(&worktree)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap();
            assert!(out.status.success());
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        let base = oid();
        std::fs::write(worktree.join("docs/a.txt"), "reviewed docs change\n").unwrap();
        std::fs::write(worktree.join("lib/b.txt"), "reviewed library change\n").unwrap();
        git_commit(&worktree, "submitted work");
        let tip = oid();
        let store = project_store(dir);
        store
            .update("tasks", TASK_PASS, None, &mut |row| {
                row.fields.insert("assignedBase".into(), text(&base));
                row.fields.insert("tip".into(), text(&tip));
                Ok(None)
            })
            .unwrap();
        // The second seeded task has no changes: its checkpoint is on main.
        // Leaving its tip unknown would correctly hold every promotion.
        store
            .update("tasks", TASK_FAIL, None, &mut |row| {
                row.fields.insert("assignedBase".into(), text(&base));
                row.fields.insert("tip".into(), text(&base));
                Ok(None)
            })
            .unwrap();
        for reviewer in [AUTHOR, REVIEWER_A, REVIEWER_B, REVIEWER_C, LEADER] {
            store
                .update("agents", reviewer, None, &mut |row| {
                    row.fields
                        .insert("worktree".into(), text(worktree.to_str().unwrap()));
                    if reviewer == AUTHOR {
                        row.fields.insert("base".into(), text(&base));
                        row.fields.insert("branch".into(), text("wefton/worker"));
                    }
                    Ok(None)
                })
                .unwrap();
        }
        bind(dir)
            .update("projects", PROJECT, None, &mut |row| {
                row.fields
                    .insert("repo".into(), text(worktree.to_str().unwrap()));
                Ok(None)
            })
            .unwrap();
        let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
        let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
        let ra = a["review_request"]["message_id"].as_str().unwrap();
        let rb = b["review_request"]["message_id"].as_str().unwrap();
        let findings = saved_findings();
        for (reviewer, request, verdict, finding) in [
            (REVIEWER_A, ra, "PASS", &findings[0]),
            (REVIEWER_B, rb, second_verdict, &findings[1]),
        ] {
            let out = record_finding(dir, reviewer, request, verdict, finding);
            assert!(
                out.status.success(),
                "stdout: {}\nstderr: {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
        let store = project_store(dir);
        let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
        let JsonValue::Array(reviews) = &task.fields["reviews"] else {
            panic!("reviews")
        };
        let JsonValue::Object(review) = &reviews[0] else {
            panic!("review")
        };
        assert_eq!(review["verdict"], text(second_verdict));
        let events = store.list("quality-events", &|_| true).unwrap();
        let JsonValue::Array(kept) = &events[0].fields["findings"] else {
            panic!("findings")
        };
        assert_eq!(kept.len(), 2);
        for (i, value) in kept.iter().enumerate() {
            let JsonValue::Object(f) = value else {
                panic!("finding")
            };
            assert_eq!(f["id"], text("finding-1"));
            assert_eq!(f["text"], text(findings[i]["text"].as_str().unwrap()));
            assert_eq!(
                f["evidence_ref"],
                text(findings[i]["evidence_ref"].as_str().unwrap())
            );
            let JsonValue::Object(parts) = &task.fields["reviewPartVerdicts"] else {
                panic!("parts")
            };
            let JsonValue::Object(part) = &parts[if i == 0 { "p1" } else { "p2" }] else {
                panic!("part")
            };
            let JsonValue::Array(original) = &part["findings"] else {
                panic!("findings")
            };
            let mut unchanged = f.clone();
            unchanged.insert("rule_id".into(), text(""));
            assert_eq!(
                JsonValue::Object(unchanged),
                original[0],
                "every signed field survives"
            );
        }
        if second_verdict == "PASS" {
            let out = run(
                dir,
                &[
                    "review",
                    "promote",
                    "--task",
                    TASK_PASS,
                    "--expect-main",
                    &base,
                    "--project",
                    PROJECT,
                    "--actor",
                    "human:operator",
                    "--no-check-reason",
                    "no checks for fixture",
                ],
            );
            assert!(!String::from_utf8_lossy(&out.stderr).contains("has no passing review"));
            assert!(
                out.status.success(),
                "stdout: {}\nstderr: {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}
