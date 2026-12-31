//! Run-ledger tests: chain, completion, export and post-completion.

use super::*;

#[test]
fn chain_entries_link_in_write_order() {
    let store = MemoryStore::new();
    let first = run_ledger::chain_body_hash(&BTreeMap::from([("k".to_string(), text("one"))]))
        .expect("hash one");
    let second = run_ledger::chain_body_hash(&BTreeMap::from([("k".to_string(), text("two"))]))
        .expect("hash two");
    let hash1 =
        run_ledger::chain_append(&store, "task-1", "verdict", "quality_events", "r1", &first)
            .expect("first link");
    let hash2 =
        run_ledger::chain_append(&store, "task-1", "turn", "host-run-records", "t1", &second)
            .expect("second link");
    assert_ne!(hash1, hash2);
    let head = store
        .get("ledger-chain", "head:task-1")
        .expect("read head")
        .expect("head present");
    assert_eq!(
        head.fields.get("tip"),
        Some(&JsonValue::String(hash2)),
        "head pins the latest link"
    );
    let entry = store
        .get("ledger-chain", "entry:task-1:0000000001")
        .expect("read entry")
        .expect("entry present");
    assert_eq!(
        entry.fields.get("prev_hash"),
        Some(&JsonValue::String(hash1)),
        "entries link to the previous row in write order"
    );
}

#[test]
fn seal_completion_refuses_over_a_broken_chain() {
    use wefton_review::review::ledger::commit;
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    commit(&signed_review("r1", "task-1", 0, Verdict::Pass), &store).expect("commit");
    store
        .delete("quality_events", "r1", None)
        .expect("delete verdict");
    // Completion verifies the whole chain first: it refuses, writes an
    // audit row, and appends no anchor over the failed verification.
    let error =
        run_ledger::seal_completion(&store, "proj-a", "task-1", std::time::UNIX_EPOCH).unwrap_err();
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String("ledger_chain_broken".to_string()))
    );
    let audits = store
        .list("ledger-audit", &|_| true)
        .expect("read audit rows");
    assert_eq!(audits.len(), 1, "refusal must be audited");
    assert!(
        run_ledger::latest_anchor(&store, "task-1")
            .expect("read anchors")
            .is_none(),
        "no anchor may bless a broken chain"
    );
}

// BEGIN REVIEW TESTS (kept; assertions unchanged)
#[test]
fn review_export_open_run_then_append() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    run_ledger::seal_completion(&store, "proj-a", "task-1", std::time::UNIX_EPOCH).unwrap();
    wefton_review::review::ledger::commit(
        &signed_review("new-review", "task-1", 0, Verdict::Pass),
        &store,
    )
    .unwrap();
    let result = run_ledger::seal_completion(
        &store,
        "proj-a",
        "task-1",
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(60),
    );
    assert!(
        result.is_ok(),
        "new legitimate verdict prevents completion: {result:?}"
    );
}

#[test]
fn review_unrelated_unstamped_consumption_is_excluded() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    seed_approval(
        &store,
        "other-approval",
        "human:operator",
        "APPROVED",
        "proj-a",
    );
    store
        .update("approvals", "other-approval", None, &mut |row| {
            row.fields
                .insert("consumedAt".into(), text("2026-01-01T01:00:00Z"));
            Ok(None)
        })
        .unwrap();
    let bodies = run_ledger::collect(&store, "proj-a", "task-1").unwrap();
    assert!(!bodies.iter().any(|b| matches!(&b.body, JsonValue::Object(f) if f.get("approval_id") == Some(&text("other-approval")))), "unrelated unstamped approval included");
}

#[test]
fn review_first_unlinked_row_is_detected() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    seed_turn(&store, "turn-row-1", "agent-author", "turn-1");
    store
        .update("host-run-records", "turn-row-1", None, &mut |row| {
            row.fields
                .insert("ledgerBodyHash".into(), text("written-hash"));
            Ok(None)
        })
        .unwrap();
    let result = run_ledger::seal_completion(&store, "proj-a", "task-1", std::time::UNIX_EPOCH);
    assert!(
        result.is_err(),
        "unlinked first row was accepted: {result:?}"
    );
}

#[test]
fn review_truncated_turn_without_recorded_task_excluded() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    seed_turn(&store, "turn-other", "agent-author", "turn-1");
    store
        .update("host-run-records", "turn-other", None, &mut |row| {
            row.fields
                .insert("taskIds".into(), JsonValue::Array(vec![]));
            row.fields.insert("taskIdsTotal".into(), unsigned(100));
            row.fields.insert("truncated".into(), JsonValue::Bool(true));
            Ok(None)
        })
        .unwrap();
    let bodies = run_ledger::collect(&store, "proj-a", "task-1").unwrap();
    assert_eq!(
        bodies.iter().filter(|body| body.kind == "turn").count(),
        0,
        "truncated turn with no recorded task included"
    );
}
// END REVIEW TESTS

#[test]
fn review_completed_reexport_rejects_edited_snapshot() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    run_ledger::seal_completion(&store, "proj-a", "task-1", std::time::UNIX_EPOCH).unwrap();
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("assignee".into(), text("changed-author"));
            Ok(None)
        })
        .unwrap();
    assert!(run_ledger::verify_live(&store, "proj-a", "task-1").is_err());
    let reexport = run_ledger::seal_completion(
        &store,
        "proj-a",
        "task-1",
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(60),
    );
    println!("reexport accepted: {}", reexport.is_ok());
    println!(
        "live verification after reexport succeeds: {}",
        run_ledger::verify_live(&store, "proj-a", "task-1").is_ok()
    );
    assert!(reexport.is_err(), "edited completed snapshot was resealed");
}

#[test]
fn review_approval_edit_detected_before_completion() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    seed_approval(&store, "appr-1", "agent:agent-author", "APPROVED", "proj-a");
    seed_consumed(&store, "appr-1", Some("task-1"));
    store
        .update("approvals", "appr-1", None, &mut |row| {
            row.fields.insert("decision".into(), text("REJECTED"));
            Ok(None)
        })
        .unwrap();
    let checked = run_ledger::verify_chain(&store, "proj-a", "task-1");
    println!("chain verification after approval edit: {checked:?}");
    assert!(checked.is_err(), "edited consumed approval accepted");
}

#[test]
fn dropped_truncated_turns_show_a_generic_not_recorded_count() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    for id in ["turn-old-1", "turn-old-2"] {
        seed_turn(&store, id, "agent-author", id);
        store
            .update("host-run-records", id, None, &mut |row| {
                row.fields
                    .insert("taskIds".into(), JsonValue::Array(vec![]));
                row.fields.insert("taskIdsTotal".into(), unsigned(100));
                row.fields.insert("truncated".into(), JsonValue::Bool(true));
                Ok(None)
            })
            .unwrap();
    }
    let bodies = run_ledger::collect(&store, "proj-a", "task-1").unwrap();
    assert_eq!(
        bodies.iter().filter(|body| body.kind == "turn").count(),
        0,
        "a dropped turn must not be attributed to this task"
    );
    let gaps: Vec<&JsonValue> = bodies
        .iter()
        .filter(|body| body.kind == "turn_not_recorded")
        .map(|body| &body.body)
        .collect();
    assert_eq!(gaps.len(), 1, "one generic indicator, not one per turn");
    let JsonValue::Object(gap) = gaps[0] else {
        panic!("indicator object");
    };
    assert_eq!(
        gap.get("observed"),
        Some(&text("turn_evidence_not_recorded"))
    );
    assert_eq!(gap.get("count"), Some(&unsigned(2)));
    for attributed in ["task_id", "task_ids", "agent_id", "turn_id", "run_id"] {
        assert!(
            !gap.contains_key(attributed),
            "the indicator must not attribute the dropped turns ({attributed})"
        );
    }
}

#[test]
fn removed_or_unlinked_consumption_records_fail_before_completion() {
    // Removing the consumed approval, removing its action record, or
    // leaving either without a chain link must each fail verification
    // while the run is still open.
    for damage in ["approval", "action", "unlinked-approval", "unlinked-action"] {
        let store = MemoryStore::new();
        seed_task(&store, "task-1");
        seed_agent(&store, "agent-author");
        seed_agent(&store, "agent-reviewer");
        seed_approval(&store, "appr-1", "agent:agent-author", "APPROVED", "proj-a");
        match damage {
            "approval" => {
                seed_consumed(&store, "appr-1", Some("task-1"));
                run_ledger::verify_chain(&store, "proj-a", "task-1").expect("intact first");
                store.delete("approvals", "appr-1", None).unwrap();
            }
            "action" => {
                seed_consumed(&store, "appr-1", Some("task-1"));
                run_ledger::verify_chain(&store, "proj-a", "task-1").expect("intact first");
                store
                    .delete("action-audit", "execute:appr-1", None)
                    .unwrap();
            }
            "unlinked-approval" => {
                store
                    .update("approvals", "appr-1", None, &mut |row| {
                        row.fields
                            .insert("consumedAt".into(), text("2026-01-01T01:00:00Z"));
                        row.fields.insert("consumedTaskId".into(), text("task-1"));
                        Ok(None)
                    })
                    .unwrap();
            }
            _ => {
                seed_action_audit(&store, "appr-1", "task-1");
            }
        }
        let checked = run_ledger::verify_chain(&store, "proj-a", "task-1");
        assert_eq!(
            checked.as_ref().err().and_then(reason_of),
            Some(&JsonValue::String("ledger_chain_broken".to_string())),
            "{damage}: {checked:?}"
        );
        assert!(
            run_ledger::seal_completion(&store, "proj-a", "task-1", std::time::UNIX_EPOCH).is_err(),
            "{damage}: completion sealed over damaged consumption evidence"
        );
    }
}

#[test]
fn export_of_a_completed_run_never_seals_again() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    // Open: exported unsealed, and no anchor is written.
    let open = run_ledger::export_run(&store, "proj-a", "task-1", std::time::UNIX_EPOCH).unwrap();
    assert!(!open.sealed);
    assert!(
        run_ledger::latest_anchor(&store, "task-1")
            .unwrap()
            .is_none()
    );
    let sealed = run_ledger::seal_completion(
        &store,
        "proj-a",
        "task-1",
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(10),
    )
    .unwrap();
    let anchors = || store.list("ledger-anchors", &|_| true).unwrap().len();
    assert_eq!(anchors(), 1);
    // Completed: the export is the sealed snapshot, byte for byte the same
    // tip, however often and whenever it is exported.
    for later in [20, 30] {
        let export = run_ledger::export_run(
            &store,
            "proj-a",
            "task-1",
            std::time::UNIX_EPOCH + std::time::Duration::from_secs(later),
        )
        .unwrap();
        assert!(export.sealed);
        assert_eq!(export.tip, sealed.tip);
        assert_eq!(export.count, sealed.count);
        run_ledger::verify_bundle(&export.bundle).expect("sealed bundle verifies");
    }
    assert_eq!(anchors(), 1, "export appended an anchor after completion");
    // Edit a collected but unchained field, then export again: refused,
    // nothing resealed, live verification stays failed.
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("assignee".into(), text("changed-author"));
            Ok(None)
        })
        .unwrap();
    let refused = run_ledger::export_run(
        &store,
        "proj-a",
        "task-1",
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(40),
    )
    .unwrap_err();
    assert_eq!(
        reason_of(&refused),
        Some(&JsonValue::String("ledger_anchor_mismatch".to_string()))
    );
    assert_eq!(anchors(), 1, "a refused export appended an anchor");
    assert!(run_ledger::verify_live(&store, "proj-a", "task-1").is_err());
    assert_eq!(
        store.list("ledger-audit", &|_| true).unwrap().len(),
        1,
        "the refusal is audited"
    );
}

#[test]
fn sealed_not_recorded_count_does_not_drift_with_later_project_turns() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    // A turn row that records no task and whose task list was truncated:
    // it is in no run's chain and can be tied to none.
    let truncate = |id: &str| {
        store.seed(
            "host-run-records",
            id,
            BTreeMap::from([
                ("kind".to_string(), text("native-rpc")),
                ("action".to_string(), text("send_turn")),
                ("projectId".to_string(), text("proj-a")),
                ("agentId".to_string(), text("agent-author")),
                ("turnId".to_string(), text(id)),
                ("taskIds".to_string(), JsonValue::Array(vec![])),
                ("taskIdsTotal".to_string(), unsigned(100)),
                ("truncated".to_string(), JsonValue::Bool(true)),
            ]),
        );
    };
    truncate("turn-old-1");
    let sealed =
        run_ledger::seal_completion(&store, "proj-a", "task-1", std::time::UNIX_EPOCH).unwrap();
    // Another run of the project later leaves one more unattributable turn.
    truncate("turn-old-2");
    run_ledger::verify_live(&store, "proj-a", "task-1").expect("the seal still verifies");
    let export = run_ledger::export_run(
        &store,
        "proj-a",
        "task-1",
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(export.tip, sealed.tip);
    assert_eq!(export.turns_not_recorded, 1, "the sealed count is exported");
}

#[test]
fn review_unmarked_anchor_injection_must_fail() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    run_ledger::seal_completion(&store, "proj-a", "task-1", std::time::UNIX_EPOCH).unwrap();
    store
        .update("tasks", "task-1", None, &mut |row| {
            row.fields.insert("assignee".into(), text("changed-author"));
            Ok(None)
        })
        .unwrap();
    assert!(run_ledger::verify_live(&store, "proj-a", "task-1").is_err());
    // Forge a seal for the edited snapshot: a correct tip, count and
    // prev_tip, inserted straight into the anchors with no written hash
    // and no chain link.
    let fake_at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(60);
    let bodies = run_ledger::collect(&store, "proj-a", "task-1").unwrap();
    let bundle = run_ledger::seal("proj-a", "task-1", fake_at, &bodies).unwrap();
    let JsonValue::Object(header) = &bundle else {
        panic!("bundle object");
    };
    let genuine = run_ledger::latest_anchor(&store, "task-1")
        .unwrap()
        .expect("completion seal");
    store.seed(
        "ledger-anchors",
        "anchor:task-1:60:000000000",
        BTreeMap::from([
            ("task_id".to_string(), text("task-1")),
            ("tip".to_string(), header["tip"].clone()),
            ("count".to_string(), header["count"].clone()),
            (
                "exported_at".to_string(),
                JsonValue::Object(BTreeMap::from([
                    ("nanos".to_string(), unsigned(0)),
                    ("secs".to_string(), unsigned(60)),
                ])),
            ),
            ("prev_tip".to_string(), text(&genuine.tip)),
        ]),
    );
    let live = run_ledger::verify_live(&store, "proj-a", "task-1");
    let export = run_ledger::export_run(
        &store,
        "proj-a",
        "task-1",
        fake_at + std::time::Duration::from_secs(1),
    );
    println!("live after fake anchor: {live:?}");
    assert!(
        live.is_err(),
        "unmarked fake anchor blessed edited snapshot"
    );
    assert!(
        export.is_err(),
        "export blessed edited snapshot via fake anchor"
    );
    // The forged row is never taken for the seal, and nothing completes
    // over it.
    assert_eq!(
        run_ledger::latest_anchor(&store, "task-1").unwrap(),
        Some(genuine)
    );
    assert!(
        run_ledger::seal_completion(
            &store,
            "proj-a",
            "task-1",
            fake_at + std::time::Duration::from_secs(2)
        )
        .is_err()
    );
}

#[test]
fn unmarked_rows_of_always_chained_collections_are_never_trusted() {
    // An attribution or an admission record inserted for the run with no
    // written hash and no chain link is damage, not a legacy row.
    for collection in ["blind-reviews", "runtime-admissions"] {
        let store = MemoryStore::new();
        seed_task(&store, "task-1");
        seed_agent(&store, "agent-author");
        seed_agent(&store, "agent-reviewer");
        let fields = if collection == "blind-reviews" {
            BTreeMap::from([
                ("request_id".to_string(), text("forged")),
                ("task_id".to_string(), text("task-1")),
                ("author_alias".to_string(), text("author-000000000000")),
                ("author_identity".to_string(), text("agent-author")),
                ("reviewer".to_string(), text("agent-reviewer")),
            ])
        } else {
            BTreeMap::from([
                ("projectId".to_string(), text("proj-a")),
                ("agentId".to_string(), text("agent-author")),
                ("taskId".to_string(), text("task-1")),
                ("turnId".to_string(), text("turn-forged")),
                ("ready".to_string(), JsonValue::Bool(true)),
            ])
        };
        store.seed(collection, "forged", fields);
        let checked = run_ledger::verify_chain(&store, "proj-a", "task-1");
        assert_eq!(
            checked.as_ref().err().and_then(reason_of),
            Some(&JsonValue::String("ledger_chain_broken".to_string())),
            "{collection}: {checked:?}"
        );
    }
}

#[test]
fn post_completion_message_exports_with_after_completion_section() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    let sealed = run_ledger::seal_completion(
        &store,
        "proj-a",
        "task-1",
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(10),
    )
    .unwrap();
    // No additions: the bundle keeps its legacy shape, no section.
    let clean = run_ledger::export_run(
        &store,
        "proj-a",
        "task-1",
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(20),
    )
    .unwrap();
    assert!(clean.sealed);
    assert!(clean.after_completion.is_empty());
    let JsonValue::Object(header) = &clean.bundle else {
        panic!("bundle object");
    };
    assert!(!header.contains_key("after_completion"));
    // A follow-up message after completion: export succeeds, the sealed
    // tip is unchanged, and the message is shown in its own section.
    seed_message(&store, "msg-2", "task-1");
    let export = run_ledger::export_run(
        &store,
        "proj-a",
        "task-1",
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(30),
    )
    .unwrap();
    assert!(export.sealed);
    assert_eq!(export.tip, sealed.tip);
    assert_eq!(export.count, sealed.count);
    assert_eq!(export.after_completion.len(), 1);
    assert_eq!(export.later_records, 1);
    assert_eq!(after_section(&export.bundle).len(), 1);
    run_ledger::verify_bundle(&export.bundle).expect("sectioned bundle verifies");
    run_ledger::verify_live(&store, "proj-a", "task-1").expect("live run verifies");
}

#[test]
fn post_completion_message_edit_still_refuses() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    seed_message(&store, "msg-1", "task-1");
    run_ledger::seal_completion(
        &store,
        "proj-a",
        "task-1",
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(10),
    )
    .unwrap();
    // Rewrite sealed evidence after the seal: refused as tampering.
    store
        .update("messages", "msg-1", None, &mut |row| {
            row.fields.insert(
                "body".into(),
                JsonValue::Object(BTreeMap::from([(
                    "kind".to_string(),
                    text("rewritten_request"),
                )])),
            );
            Ok(None)
        })
        .unwrap();
    let refused = run_ledger::export_run(
        &store,
        "proj-a",
        "task-1",
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(20),
    )
    .unwrap_err();
    assert_eq!(
        reason_of(&refused),
        Some(&JsonValue::String("ledger_anchor_mismatch".to_string()))
    );
    assert!(run_ledger::verify_live(&store, "proj-a", "task-1").is_err());
}

#[test]
fn legacy_anchor_without_hashes_keeps_count_only_behavior() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    // seal_and_anchor writes the pre-hash anchor shape.
    run_ledger::seal_and_anchor(&store, "proj-a", "task-1", std::time::UNIX_EPOCH).unwrap();
    let anchor = run_ledger::latest_anchor(&store, "task-1")
        .unwrap()
        .unwrap();
    assert!(anchor.sealed_body_hashes.is_none());
    let clean = run_ledger::export_run(
        &store,
        "proj-a",
        "task-1",
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(20),
    )
    .unwrap();
    assert!(clean.after_completion.is_empty());
    // Legacy anchors cannot tell additions from tampering: unchanged.
    seed_message(&store, "msg-2", "task-1");
    let refused = run_ledger::export_run(
        &store,
        "proj-a",
        "task-1",
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(30),
    )
    .unwrap_err();
    assert_eq!(
        reason_of(&refused),
        Some(&JsonValue::String("ledger_anchor_mismatch".to_string()))
    );
}

#[test]
fn after_completion_section_tamper_fails_verify() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    run_ledger::seal_completion(
        &store,
        "proj-a",
        "task-1",
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(10),
    )
    .unwrap();
    seed_message(&store, "msg-2", "task-1");
    let export = run_ledger::export_run(
        &store,
        "proj-a",
        "task-1",
        std::time::UNIX_EPOCH + std::time::Duration::from_secs(30),
    )
    .unwrap();
    let mut forged = export.bundle.clone();
    let JsonValue::Object(header) = &mut forged else {
        panic!("bundle object");
    };
    let Some(JsonValue::Object(section)) = header.get_mut("after_completion") else {
        panic!("after-completion section");
    };
    let Some(JsonValue::Array(records)) = section.get_mut("records") else {
        panic!("after-completion records");
    };
    let JsonValue::Object(first) = &mut records[0] else {
        panic!("section record object");
    };
    first.insert("body".to_string(), text("forged"));
    assert!(run_ledger::verify_bundle(&forged).is_err());
}
