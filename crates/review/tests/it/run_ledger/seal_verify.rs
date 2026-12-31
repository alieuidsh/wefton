//! Run-ledger tests: collect, seal, verify and anchors.

use super::*;

#[test]
fn unlinked_verdict_row_inserted_before_completion_is_refused() {
    let store = chained_run();
    let mut forged = store
        .get("quality_events", "r1")
        .expect("read verdict")
        .expect("verdict row")
        .fields;
    forged.remove("ledgerBodyHash");
    store.seed("quality_events", "r-forged", forged);
    assert_eq!(
        count_kind(&store, "verdict"),
        1,
        "unlinked verdict collected"
    );
    let named = Some(&JsonValue::String("quality_events/r-forged".to_string()));
    let close = run_ledger::prepare_completion(&store, "proj-a", "task-1", std::time::UNIX_EPOCH)
        .expect_err("close must refuse");
    assert_eq!(unlinked_row_of(&close), named);
    assert!(close.message.contains("quality_events/r-forged"));
    let export = run_ledger::export_run(&store, "proj-a", "task-1", std::time::UNIX_EPOCH)
        .expect_err("export must refuse");
    assert_eq!(unlinked_row_of(&export), named);
    let verify = run_ledger::verify_chain(&store, "proj-a", "task-1").expect_err("verify fails");
    assert_eq!(unlinked_row_of(&verify), named);
    assert!(
        store.list("ledger-anchors", &|_| true).unwrap().is_empty(),
        "a refused run was sealed"
    );
}

#[test]
fn unlinked_turn_row_inserted_before_completion_is_refused() {
    let store = chained_run();
    seed_unlinked_turn(&store, "turn-forged", "turn-9", "task-1");
    assert_eq!(count_kind(&store, "turn"), 1, "unlinked turn collected");
    let named = Some(&JsonValue::String(
        "host-run-records/turn-forged".to_string(),
    ));
    let close = run_ledger::prepare_completion(&store, "proj-a", "task-1", std::time::UNIX_EPOCH)
        .expect_err("close must refuse");
    assert_eq!(unlinked_row_of(&close), named);
    assert!(close.message.contains("host-run-records/turn-forged"));
    let export = run_ledger::export_run(&store, "proj-a", "task-1", std::time::UNIX_EPOCH)
        .expect_err("export must refuse");
    assert_eq!(unlinked_row_of(&export), named);
    let verify = run_ledger::verify_chain(&store, "proj-a", "task-1").expect_err("verify fails");
    assert_eq!(unlinked_row_of(&verify), named);
    assert!(
        store.list("ledger-anchors", &|_| true).unwrap().is_empty(),
        "a refused run was sealed"
    );
}

#[test]
fn chained_run_closes_exports_and_verifies() {
    let store = chained_run();
    assert_eq!(count_kind(&store, "verdict"), 1);
    assert_eq!(count_kind(&store, "turn"), 1);
    let sealed = run_ledger::seal_and_anchor(&store, "proj-a", "task-1", std::time::UNIX_EPOCH)
        .expect("close seals");
    let export =
        run_ledger::export_run(&store, "proj-a", "task-1", std::time::UNIX_EPOCH).expect("export");
    assert!(export.sealed);
    assert_eq!(export.tip, sealed.tip);
    run_ledger::verify_bundle(&export.bundle).expect("bundle verifies");
    let live = run_ledger::verify_live(&store, "proj-a", "task-1").expect("live verifies");
    assert_eq!(live.tip, sealed.tip);
}

#[test]
fn blind_seal_is_idempotent_and_conflicts_on_rewrite() {
    let store = MemoryStore::new();
    let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(10);
    let alias = run_ledger::seal_attribution(&store, "task-1", "req-1", "agent-a", "agent-r", at)
        .expect("seal");
    assert!(alias.starts_with("author-"));
    assert_eq!(alias.len(), "author-".len() + 12);
    let again = run_ledger::seal_attribution(&store, "task-1", "req-1", "agent-a", "agent-r", at)
        .expect("reseal");
    assert_eq!(again, alias);
    let conflict =
        run_ledger::seal_attribution(&store, "task-1", "req-1", "agent-other", "agent-r", at)
            .unwrap_err();
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        reason_of(&conflict),
        Some(&JsonValue::String("blind_seal_conflict".to_string()))
    );
    let seal = run_ledger::sealed_attribution(&store, "req-1")
        .expect("read seal")
        .expect("seal present");
    assert_eq!(seal.author_alias, alias);
    assert_eq!(seal.author_identity, "agent-a");
    assert_eq!(
        run_ledger::sealed_alias(&store, "req-missing").expect("read"),
        None
    );
}

// The seal's lost chain number is retried by the review command (a staged
// seal never sees its publish conflict itself), and request ids are unique
// per run: a same-request race reaches production through `review assign`
// and `dispatch launch` only, pinned by their forced tests. No direct-call
// race test belongs here: it would pin a path production never takes.

#[test]
fn commit_resolves_the_sealed_alias() {
    use wefton_review::review::ledger::commit;
    let store = MemoryStore::new();
    let alias = run_ledger::seal_attribution(
        &store,
        "task-1",
        "req-r1",
        "agent-author",
        "agent-reviewer",
        std::time::UNIX_EPOCH,
    )
    .expect("seal");
    let event = commit(&signed_review("r1", "task-1", 0, Verdict::Pass), &store).expect("commit");
    assert_eq!(event.author_alias.as_deref(), Some(alias.as_str()));
    assert_eq!(event.author.identity, "agent-author");
    // A second commit of the same verdict stays idempotent.
    let again = commit(&signed_review("r1", "task-1", 0, Verdict::Pass), &store).expect("recommit");
    assert_eq!(again, event);
}

#[test]
fn collect_seal_verify_round_trip() {
    use wefton_review::review::ledger::commit;
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    seed_turn(&store, "turn-row-1", "agent-author", "turn-1");
    seed_message(&store, "msg-1", "task-1");
    run_ledger::seal_attribution(
        &store,
        "task-1",
        "req-r1",
        "agent-author",
        "agent-reviewer",
        std::time::UNIX_EPOCH,
    )
    .expect("seal");
    commit(&signed_review("r1", "task-1", 0, Verdict::Pass), &store).expect("commit");

    let bodies = run_ledger::collect(&store, "proj-a", "task-1").expect("collect");
    let kinds: Vec<&str> = bodies.iter().map(|body| body.kind.as_str()).collect();
    assert_eq!(
        kinds,
        vec![
            "run",
            "verdict",
            "attribution",
            "capability",
            "capability",
            "turn",
            "approval",
            "approval",
        ]
    );
    let turn = bodies
        .iter()
        .find(|body| body.kind == "turn")
        .expect("turn body");
    let JsonValue::Object(turn) = &turn.body else {
        panic!("turn object");
    };
    let JsonValue::Object(tokens) = turn.get("tokens").expect("tokens") else {
        panic!("tokens object");
    };
    assert_eq!(tokens.get("tokensIn"), Some(&unsigned(100)));
    assert_eq!(tokens.get("tokensTotal"), Some(&unsigned(150)));

    let bundle =
        run_ledger::seal("proj-a", "task-1", std::time::UNIX_EPOCH, &bodies).expect("seal");
    let JsonValue::Object(header) = &bundle else {
        panic!("bundle object");
    };
    assert_eq!(
        header.get("schema"),
        Some(&JsonValue::String("run-ledger-v1".to_string()))
    );
    let report = run_ledger::verify_bundle(&bundle).expect("verify");
    assert_eq!(report.records, 8);
    assert_eq!(report.project, "proj-a");
    assert_eq!(report.task, "task-1");
    assert!(!report.tip.is_empty());
}

#[test]
fn verify_detects_edit_deletion_and_reorder() {
    use wefton_review::review::ledger::commit;
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    commit(&signed_review("r1", "task-1", 0, Verdict::Pass), &store).expect("commit");
    let bodies = run_ledger::collect(&store, "proj-a", "task-1").expect("collect");
    let bundle =
        run_ledger::seal("proj-a", "task-1", std::time::UNIX_EPOCH, &bodies).expect("seal");

    // Edit one byte-equivalent: change a body string.
    let mut edited = bundle.clone();
    let records = bundle_records_mut(&mut edited);
    let JsonValue::Object(first) = &mut records[0] else {
        panic!("record object");
    };
    let JsonValue::Object(body) = first.get_mut("body").expect("body") else {
        panic!("body object");
    };
    body.insert("state".to_string(), text("TAMPERED"));
    let error = run_ledger::verify_bundle(&edited).unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String("ledger_record_modified".to_string()))
    );

    // Delete the middle record and repair the count: the chain still breaks.
    let mut deleted = bundle.clone();
    let count = bundle_records(&deleted).len();
    {
        let records = bundle_records_mut(&mut deleted);
        records.remove(1);
        let JsonValue::Object(header) = &mut deleted else {
            panic!("bundle object");
        };
        header.insert("count".to_string(), unsigned((count - 1) as u64));
    }
    let error = run_ledger::verify_bundle(&deleted).unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure);

    // Reorder two records: the links no longer match.
    let mut reordered = bundle.clone();
    bundle_records_mut(&mut reordered).swap(0, 1);
    let error = run_ledger::verify_bundle(&reordered).unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure);

    // A foreign schema is refused as well.
    let mut foreign = bundle.clone();
    let JsonValue::Object(header) = &mut foreign else {
        panic!("bundle object");
    };
    header.insert("schema".to_string(), text("other"));
    let error = run_ledger::verify_bundle(&foreign).unwrap_err();
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String("ledger_bundle_schema".to_string()))
    );
}

#[test]
fn anchors_detect_live_edits_and_deletions() {
    use wefton_review::review::ledger::commit;
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    commit(&signed_review("r1", "task-1", 0, Verdict::Pass), &store).expect("commit");
    let missing = run_ledger::verify_live(&store, "proj-a", "task-1").unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
    assert_eq!(
        reason_of(&missing),
        Some(&JsonValue::String("ledger_anchor_missing".to_string()))
    );

    let sealed = run_ledger::seal_and_anchor(&store, "proj-a", "task-1", std::time::UNIX_EPOCH)
        .expect("anchor");
    let report = run_ledger::verify_live(&store, "proj-a", "task-1").expect("live ok");
    assert_eq!(report.tip, sealed.tip);

    // Edit a live verdict row: the rebuilt chain no longer matches the anchor.
    store
        .update("quality_events", "r1", None, &mut |row| {
            row.fields
                .insert("brief_had_acceptance_tests".to_string(), text("partial"));
            Ok(None)
        })
        .expect("tamper");
    let error = run_ledger::verify_live(&store, "proj-a", "task-1").unwrap_err();
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String("ledger_chain_broken".to_string()))
    );

    // Delete the row instead: the chain entry's record is missing.
    store
        .delete("quality_events", "r1", None)
        .expect("delete verdict");
    let error = run_ledger::verify_live(&store, "proj-a", "task-1").unwrap_err();
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String("ledger_chain_broken".to_string()))
    );
}

#[test]
fn completion_anchor_verifies_without_manual_export() {
    use wefton_review::review::ledger::commit;
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    seed_agent(&store, "agent-reviewer");
    seed_turn(&store, "turn-row-1", "agent-author", "turn-1");
    commit(&signed_review("r1", "task-1", 0, Verdict::Pass), &store).expect("commit");
    // The completion path anchors in one step; no separate export is
    // needed before live verification works.
    let sealed = run_ledger::seal_and_anchor(&store, "proj-a", "task-1", std::time::UNIX_EPOCH)
        .expect("completion anchor");
    assert!(
        !sealed.anchor_id.is_empty(),
        "completion must append an anchor"
    );
    let report = run_ledger::verify_live(&store, "proj-a", "task-1").expect("live ok");
    assert_eq!(report.tip, sealed.tip);
    assert_eq!(report.records, sealed.count);
}

#[test]
fn anchors_link_to_the_previous_tip() {
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    let first = run_ledger::seal_and_anchor(&store, "proj-a", "task-1", std::time::UNIX_EPOCH)
        .expect("first anchor");
    let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(60);
    let second =
        run_ledger::seal_and_anchor(&store, "proj-a", "task-1", at).expect("second anchor");
    assert_ne!(first.anchor_id, second.anchor_id);
    let latest = run_ledger::latest_anchor(&store, "task-1")
        .expect("read anchors")
        .expect("anchor present");
    assert_eq!(latest.tip, second.tip);
    assert_eq!(latest.prev_tip.as_deref(), Some(first.tip.as_str()));
}

#[test]
fn verify_rejects_modified_bundle_metadata() {
    use wefton_review::review::ledger::commit;
    let store = MemoryStore::new();
    seed_task(&store, "task-1");
    seed_agent(&store, "agent-author");
    commit(&signed_review("r1", "task-1", 0, Verdict::Pass), &store).expect("commit");
    let bodies = run_ledger::collect(&store, "proj-a", "task-1").expect("collect");
    let bundle =
        run_ledger::seal("proj-a", "task-1", std::time::UNIX_EPOCH, &bodies).expect("seal");
    run_ledger::verify_bundle(&bundle).expect("untampered bundle verifies");

    // A one-byte change to the project, task or export time breaks the
    // genesis the chain is built on.
    for (field, tampered) in [
        ("project", text("proj-b")),
        ("task", text("task-2")),
        (
            "exported_at",
            JsonValue::Object(BTreeMap::from([
                ("nanos".to_string(), unsigned(0)),
                ("secs".to_string(), unsigned(1)),
            ])),
        ),
    ] {
        let mut edited = bundle.clone();
        let JsonValue::Object(header) = &mut edited else {
            panic!("bundle object");
        };
        header.insert(field.to_string(), tampered);
        let error = run_ledger::verify_bundle(&edited).unwrap_err();
        assert_eq!(
            error.code,
            ErrorCode::IntegrityFailure,
            "tampered {field} must fail closed"
        );
    }

    // A missing export time cannot re-derive the genesis either.
    let mut missing = bundle.clone();
    let JsonValue::Object(header) = &mut missing else {
        panic!("bundle object");
    };
    header.remove("exported_at");
    let error = run_ledger::verify_bundle(&missing).unwrap_err();
    assert_eq!(
        reason_of(&error),
        Some(&JsonValue::String("ledger_bundle_time".to_string()))
    );
}
