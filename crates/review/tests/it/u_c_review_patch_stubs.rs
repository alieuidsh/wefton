use wefton_review::review_record;

#[test]
fn patch_max_bytes_default() {
    assert_eq!(review_record::patch_max_bytes(), 65536);
}

#[test]
fn patch_max_files_default() {
    assert_eq!(review_record::patch_max_files(), 3);
}

#[test]
fn patch_max_changed_lines_default() {
    assert_eq!(review_record::patch_max_changed_lines(), 60);
}

#[test]
fn patch_reason_max_bytes_default() {
    assert_eq!(review_record::patch_reason_max_bytes(), 256);
}

#[test]
fn patch_max_inventory_entries_default() {
    assert_eq!(review_record::patch_max_inventory_entries(), 4096);
}

#[test]
fn patch_base_value() {
    use std::collections::BTreeMap;
    use wefton_review::review_copy::PatchBase;
    let value = PatchBase {
        review_id: "r".into(),
        round: 1,
        artifact_id: Some("a".into()),
        snapshot_ref: "s".into(),
        scope_paths: vec!["p".into()],
        author_agent_id: "u".into(),
        copy_modes: BTreeMap::from([("p".into(), 0o600)]),
    };
    let expected = PatchBase {
        review_id: "r".into(),
        round: 1,
        artifact_id: Some("a".into()),
        snapshot_ref: "s".into(),
        scope_paths: vec!["p".into()],
        author_agent_id: "u".into(),
        copy_modes: BTreeMap::from([("p".into(), 0o600)]),
    };
    assert_eq!(value, expected);
}

#[test]
fn patch_skip_value() {
    assert_eq!(
        review_record::PatchSkip::ReadOnly,
        review_record::PatchSkip::ReadOnly
    );
}

#[test]
fn patch_refusal_value() {
    assert_eq!(
        review_record::PatchRefusal::BaseMismatch,
        review_record::PatchRefusal::BaseMismatch
    );
}

#[test]
fn patch_change_value() {
    let value = review_record::PatchChange {
        change_id: "c".into(),
        path: "p".into(),
        hunk_header: "@@ -1,1 +1,1 @@".into(),
    };
    let expected = review_record::PatchChange {
        change_id: "c".into(),
        path: "p".into(),
        hunk_header: "@@ -1,1 +1,1 @@".into(),
    };
    assert_eq!(value, expected);
}

#[test]
fn returned_patch_value() {
    use std::time::SystemTime;
    use wefton_state_ports::filesystem::{EntryIdentity, EntryKind};
    let value = review_record::ReturnedPatch {
        artifact_ref: "ref".into(),
        task_id: "t".into(),
        author_agent_id: "u".into(),
        report_revision: 1,
        review_id: "r".into(),
        round: 2,
        artifact_id: "a".into(),
        copy_identity: EntryIdentity {
            device: 1,
            inode: 7,
            birth_time: SystemTime::UNIX_EPOCH,
            kind: EntryKind::Directory,
        },
        diff_sha256: "digest".into(),
        diff_bytes: vec![1, 2],
        changes: vec![review_record::PatchChange {
            change_id: "c".into(),
            path: "p".into(),
            hunk_header: "h".into(),
        }],
    };
    let expected = review_record::ReturnedPatch {
        artifact_ref: "ref".into(),
        task_id: "t".into(),
        author_agent_id: "u".into(),
        report_revision: 1,
        review_id: "r".into(),
        round: 2,
        artifact_id: "a".into(),
        copy_identity: EntryIdentity {
            device: 1,
            inode: 7,
            birth_time: SystemTime::UNIX_EPOCH,
            kind: EntryKind::Directory,
        },
        diff_sha256: "digest".into(),
        diff_bytes: vec![1, 2],
        changes: vec![review_record::PatchChange {
            change_id: "c".into(),
            path: "p".into(),
            hunk_header: "h".into(),
        }],
    };
    assert_eq!(value, expected);
}

#[test]
fn patch_return_outcome_value() {
    let value = review_record::PatchReturnOutcome::Returned {
        artifact_ref: "ref".into(),
        diff_sha256: "digest".into(),
    };
    let expected = review_record::PatchReturnOutcome::Returned {
        artifact_ref: "ref".into(),
        diff_sha256: "digest".into(),
    };
    assert_eq!(value, expected);
}

#[test]
fn patch_decision_value() {
    let value = review_record::PatchDecision::Rejected {
        change_id: "c".into(),
        reason: "reason".into(),
    };
    let expected = review_record::PatchDecision::Rejected {
        change_id: "c".into(),
        reason: "reason".into(),
    };
    assert_eq!(value, expected);
}

#[test]
fn patch_decision_request_value() {
    let value = review_record::PatchDecisionRequest {
        task_id: "t".into(),
        actor: "u".into(),
        artifact_ref: "ref".into(),
        diff_sha256: "digest".into(),
        decisions: vec![review_record::PatchDecision::Accepted {
            change_id: "c".into(),
        }],
    };
    let expected = review_record::PatchDecisionRequest {
        task_id: "t".into(),
        actor: "u".into(),
        artifact_ref: "ref".into(),
        diff_sha256: "digest".into(),
        decisions: vec![review_record::PatchDecision::Accepted {
            change_id: "c".into(),
        }],
    };
    assert_eq!(value, expected);
}

#[test]
fn patch_decision_record_value() {
    let value = review_record::PatchDecisionRecord {
        artifact_ref: "ref".into(),
        diff_sha256: "digest".into(),
        actor: "u".into(),
        decisions: vec![review_record::PatchDecision::Accepted {
            change_id: "c".into(),
        }],
    };
    let expected = review_record::PatchDecisionRecord {
        artifact_ref: "ref".into(),
        diff_sha256: "digest".into(),
        actor: "u".into(),
        decisions: vec![review_record::PatchDecision::Accepted {
            change_id: "c".into(),
        }],
    };
    assert_eq!(value, expected);
}

#[test]
fn patch_decision_outcome_value() {
    let value = review_record::PatchDecisionOutcome::Stored(review_record::PatchDecisionRecord {
        artifact_ref: "ref".into(),
        diff_sha256: "digest".into(),
        actor: "u".into(),
        decisions: vec![review_record::PatchDecision::Accepted {
            change_id: "c".into(),
        }],
    });
    let expected =
        review_record::PatchDecisionOutcome::Stored(review_record::PatchDecisionRecord {
            artifact_ref: "ref".into(),
            diff_sha256: "digest".into(),
            actor: "u".into(),
            decisions: vec![review_record::PatchDecision::Accepted {
                change_id: "c".into(),
            }],
        });
    assert_eq!(value, expected);
}

#[path = "review_copy_fakes.rs"]
mod review_copy_fakes;

#[test]
fn created_review_copy_has_no_patch_base() {
    let state = review_copy_fakes::make_state();
    let (_base, data, work) = review_copy_fakes::setup_tree(&[("a.txt", "old\n")]);
    let copy = review_copy_fakes::create_ok(&state, &data, &work, "task_patch", "reviewer", 1);
    assert_eq!(copy.patch_base, None);
    review_copy_fakes::rm(data.parent().expect("fixture parent"));
}
