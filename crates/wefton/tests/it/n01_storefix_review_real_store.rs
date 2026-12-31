use std::collections::BTreeMap;
use std::time::Duration;

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_review::review::fix_loop::{LoopEvent, LoopStatus, advance};
use wefton_review::review::ledger::{
    AcceptanceTests, Grader, IdentitySnapshot, ReviewPurpose, SignedReview, commit,
};
use wefton_review::review_record::StoredReview;
use wefton_review_rules::review_directives::Verdict;
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

const SCOPE_MESSAGE: &str = "collection requires a different store scope";
const REVIEW_COLLECTIONS: [&str; 3] = ["review_records", "quality_events", "review_fix_loops"];

fn bind(dir: std::path::PathBuf) -> FileStore {
    open_file_store(FileStoreOptions {
        dir,
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    })
}

fn stores() -> (tempfile::TempDir, FileStore, FileStore) {
    let root = tempfile::tempdir().unwrap();
    let project = bind(root.path().join("projects").join("p1"));
    let global = bind(root.path().to_path_buf());
    (root, project, global)
}

fn snapshot(identity: &str) -> IdentitySnapshot {
    IdentitySnapshot {
        identity: identity.to_string(),
        runtime: None,
        vendor: None,
        effort: None,
        reason: None,
        admitted_choice_id: None,
    }
}

fn signed_review(review_id: &str, verdict: Verdict) -> SignedReview {
    SignedReview {
        review: StoredReview {
            id: review_id.to_string(),
            reviewer_agent_id: "agent-reviewer".to_string(),
            verdict,
            summary: None,
            artifact: None,
            report_revision: 7,
            at: std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000),
            checks: Vec::new(),
            read_only_review: false,
        },
        project_id: "proj-a".to_string(),
        batch: Some("batch-1".to_string()),
        task_id: Some("task-1".to_string()),
        request_id: Some("req-1".to_string()),
        artifact_id: "art-1".to_string(),
        loop_id: Some("loop-1".to_string()),
        loop_kind: Some("repair".to_string()),
        round: 0,
        purpose: ReviewPurpose::Production,
        author: snapshot("agent-author"),
        reviewer: snapshot("agent-reviewer"),
        findings: Vec::new(),
        brief_had_acceptance_tests: AcceptanceTests::Yes,
        diff_lines: Some(10),
        diff_lines_reason: None,
        touched_file_count: Some(2),
        snapshot_file_count: None,
        grader: Grader::Code,
        transcript_refs: Vec::new(),
        evidence_refs: Vec::new(),
        audit_of: None,
        author_alias: None,
    }
}

fn unsigned(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

#[test]
fn storefix_review_collections_route_in_project_scope_only() {
    let (_root, project, global) = stores();
    for collection in REVIEW_COLLECTIONS {
        let record = InsertRecord {
            id: "r1".to_string(),
            fields: BTreeMap::from([("note".to_string(), JsonValue::String("x".to_string()))]),
        };
        let refused = global.insert(collection, &record).unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidInput, "{collection}");
        assert_eq!(refused.message, SCOPE_MESSAGE, "{collection}");
        let refused = global.get(collection, "r1").unwrap_err();
        assert_eq!(refused.message, SCOPE_MESSAGE, "{collection}");

        project.insert(collection, &record).unwrap();
        let stored = project.get(collection, "r1").unwrap().unwrap();
        assert_eq!(stored.version, 1, "{collection}");
        assert_eq!(stored.fields, record.fields, "{collection}");
    }
}

#[test]
fn storefix_ledger_commit_real_store() {
    let (_root, project, _global) = stores();
    let input = signed_review("rev-1", Verdict::Fail);

    let first = commit(&input, &project).unwrap();
    let stored = project.get("review_records", "rev-1").unwrap().unwrap();
    assert!(!stored.fields.contains_key("id"));
    assert_eq!(stored.id, "rev-1");
    assert!(project.get("quality_events", "rev-1").unwrap().is_some());

    let again = commit(&input, &project).unwrap();
    assert_eq!(again, first);

    let different = signed_review("rev-1", Verdict::Pass);
    let conflict = commit(&different, &project).unwrap_err();
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        conflict.message,
        "review already committed with a different payload"
    );
}

#[test]
fn storefix_fix_loop_advance_real_store() {
    let (_root, project, _global) = stores();
    let fields = BTreeMap::from([
        ("limit".to_string(), unsigned(3)),
        ("charged".to_string(), unsigned(0)),
        ("status".to_string(), JsonValue::String("open".to_string())),
        (
            "task_id".to_string(),
            JsonValue::String("task-1".to_string()),
        ),
        ("owner_notice_emitted".to_string(), JsonValue::Bool(false)),
        ("dispatches".to_string(), JsonValue::Object(BTreeMap::new())),
        ("verdicts".to_string(), JsonValue::Object(BTreeMap::new())),
    ]);
    project
        .insert(
            "review_fix_loops",
            &InsertRecord {
                id: "loop-1".to_string(),
                fields,
            },
        )
        .unwrap();

    let effects = advance(
        &LoopEvent::DispatchCreated {
            loop_id: "loop-1".to_string(),
            round: 1,
            dispatch_id: "disp-1".to_string(),
        },
        &project,
    )
    .unwrap();
    assert_eq!(effects.status, LoopStatus::Open);
    assert_eq!(effects.charged, 1);

    let stored = project.get("review_fix_loops", "loop-1").unwrap().unwrap();
    assert_eq!(stored.version, 2);
    assert_eq!(stored.fields["charged"], unsigned(1));
    assert!(!stored.fields.contains_key("id"));
}
