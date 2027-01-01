#[path = "review_copy_fakes.rs"]
mod review_copy_fakes;

use review_copy_fakes::extra::attach;
use review_copy_fakes::*;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::SystemTime;
use wefton_foundation::core_error::ErrorCode;
use wefton_foundation::core_error::JsonNumber;
use wefton_foundation::core_error::JsonValue;
use wefton_review::review_copy::CopyRemovalReason;
use wefton_review::review_copy::SweepRequest;
use wefton_review::review_copy::create_review_copy;
use wefton_review::review_copy::expire_review_copy;
use wefton_review::review_copy::remove_review_copy;
use wefton_review::review_copy::sweep_stale_review_copies;
use wefton_state_ports::store::InsertRecord;
use wefton_state_ports::store::StorePort;

#[test]
fn t_edge_create_invalid() {
    let state = make_state();
    let base = fresh_dir("edge-invalid");
    let data = base.join("data");
    let work = base.join("worker");
    std::fs::create_dir_all(&work).expect("test work");
    let copies = copies_of(&state);
    let error = create_review_copy(&copies, &mkreq(&data, &work, "", "agent_r", 1, 1024 * 1024))
        .expect_err("empty task refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let error = create_review_copy(&copies, &mkreq(&data, &work, "task_x", "", 1, 1024 * 1024))
        .expect_err("empty reviewer refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let error = create_review_copy(&copies, &mkreq(&data, &work, "task_x", "agent_r", 1, 0))
        .expect_err("zero max refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("positive safe integer"));
    let error = create_review_copy(
        &copies,
        &mkreq(&data, &work, "   ", "agent_r", 1, 1024 * 1024),
    )
    .expect_err("blank task refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let error = create_review_copy(
        &copies,
        &mkreq(&data, &work, "task_x", "  ", 1, 1024 * 1024),
    )
    .expect_err("blank reviewer refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let error = create_review_copy(
        &copies,
        &mkreq(Path::new("  "), &work, "task_x", "agent_r", 1, 1024 * 1024),
    )
    .expect_err("blank data refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let error = create_review_copy(
        &copies,
        &mkreq(&data, Path::new(" "), "task_x", "agent_r", 1, 1024 * 1024),
    )
    .expect_err("blank worktree refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let error = create_review_copy(
        &copies,
        &mkreq(Path::new(""), &work, "task_x", "agent_r", 1, 1024 * 1024),
    )
    .expect_err("empty data refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let error = create_review_copy(
        &copies,
        &mkreq(&data, Path::new(""), "task_x", "agent_r", 1, 1024 * 1024),
    )
    .expect_err("empty worktree refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    rm(&base);
}

#[test]
fn t_edge_create_valid() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("ok.txt", "ok")]);
    let copies = copies_of(&state);
    let copy = create_review_copy(
        &copies,
        &mkreq(&data, &work, "task_valid", "agent_v", 0, 1024 * 1024),
    )
    .expect("valid create");
    assert!(copy.created_at > SystemTime::UNIX_EPOCH);
    assert_eq!(copy.report_revision, 0);
    assert_eq!(copy.reviewer_agent_id, "agent_v");
    assert!(copy.dir.is_dir());
    assert!(copy.tmp_dir.is_dir());
    assert_eq!(
        copy.isolation
            .directories
            .iter()
            .map(|directory| directory.path.as_path())
            .collect::<Vec<_>>(),
        vec![
            copy.root_dir.parent().expect("copies root"),
            copy.root_dir.as_path()
        ]
    );
    assert_eq!(
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds"),
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    assert!(!copy.root_dir.exists());
    assert_eq!(
        std::fs::read_to_string(work.join("ok.txt")).expect("worker file"),
        "ok"
    );
    rm(&data);
    rm(&work);
}

#[test]
fn t_edge_create_nonascii() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("ok.txt", "ok")]);
    let copies = copies_of(&state);
    let copy = create_review_copy(
        &copies,
        &mkreq(
            &data,
            &work,
            "task_tâche",
            "agent_révérifié",
            1,
            1024 * 1024,
        ),
    )
    .expect("non-ascii ids accepted");
    assert!(copy.root_dir.is_dir());
    assert_eq!(
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds"),
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    assert_eq!(
        std::fs::symlink_metadata(&copy.root_dir)
            .err()
            .map(|error| error.kind()),
        Some(std::io::ErrorKind::NotFound)
    );
    rm(&data);
    rm(&work);
}

#[test]
fn t_edge_create_accented() {
    let state = make_state();
    let base = fresh_dir("edge-accénté");
    let data = base.join("données");
    let work = base.join("travail");
    std::fs::create_dir_all(&work).expect("test work");
    std::fs::write(work.join("fichier.txt"), "contenu").expect("test file");
    let copies = copies_of(&state);
    let copy = create_review_copy(
        &copies,
        &mkreq(&data, &work, "task_accent", "agent_r", 1, 1024 * 1024),
    )
    .expect("accented paths accepted");
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("fichier.txt")).expect("copy read"),
        "contenu"
    );
    assert_eq!(
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds"),
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    assert_eq!(
        std::fs::symlink_metadata(&copy.root_dir)
            .err()
            .map(|error| error.kind()),
        Some(std::io::ErrorKind::NotFound)
    );
    rm(&base);
}

#[test]
fn t_edge_create_missing_datadir() {
    let state = make_state();
    let base = fresh_dir("edge-nodata");
    let data = base.join("new-data");
    let work = base.join("worker");
    std::fs::create_dir_all(&work).expect("test work");
    std::fs::write(work.join("ok.txt"), "ok").expect("test file");
    let request = mkreq(&data, &work, "task_nd", "agent_r", 1, 1024 * 1024);
    rm(&data);
    let error = create_review_copy(&copies_of(&state), &request).expect_err("missing root refused");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("project_scope_unavailable".to_string()))
    );
    assert!(!data.exists());
    rm(&base);
}

#[test]
fn t_edge_copy_bound() {
    if !crate::review_copy_fakes::probe::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let state = make_state();
    let copies = copies_of(&state);
    let (_base, data, work) = setup_tree(&[("f5.bin", "12345"), ("f6.bin", "123456")]);

    let error = create_review_copy(&copies, &mkreq(&data, &work, "task_e1", "agent_r", 1, 4))
        .expect_err("below archive size refused");
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("review_copy_too_large".to_string()))
    );
    let error = create_review_copy(&copies, &mkreq(&data, &work, "task_e11", "agent_r", 1, 10))
        .expect_err("one byte less than the content is refused");
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    let copy = create_review_copy(
        &copies,
        &mkreq(&data, &work, "task_e2", "agent_r", 1, 65536),
    )
    .expect("roomy cap accepted");
    assert_eq!(copy.copied_bytes, 11);
    assert_eq!(
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds"),
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    assert_eq!(
        std::fs::symlink_metadata(&copy.root_dir)
            .err()
            .map(|error| error.kind()),
        Some(std::io::ErrorKind::NotFound)
    );
    let copy = create_review_copy(
        &copies,
        &mkreq(&data, &work, "task_e11b", "agent_r", 1, 65536),
    )
    .expect("roomy cap accepted");
    assert_eq!(copy.copied_bytes, 11);
    assert_eq!(copy.skipped_symlinks, Vec::<String>::new());
    assert_eq!(
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds"),
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    assert_eq!(
        std::fs::symlink_metadata(&copy.root_dir)
            .err()
            .map(|error| error.kind()),
        Some(std::io::ErrorKind::NotFound)
    );
    rm(&data);
    rm(&work);
    let (_base, data, work) = setup_tree(&[("only5.bin", "12345")]);
    let copy = create_review_copy(
        &copies,
        &mkreq(&data, &work, "task_e5b", "agent_r", 1, 65536),
    )
    .expect("above five-byte tree accepted");
    assert_eq!(copy.copied_bytes, 5);
    assert_eq!(
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds"),
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    assert_eq!(
        std::fs::symlink_metadata(&copy.root_dir)
            .err()
            .map(|error| error.kind()),
        Some(std::io::ErrorKind::NotFound)
    );
    rm(&data);
    rm(&work);
    let (_base, data, work) = setup_tree(&[("only6.bin", "123456")]);
    let copy = create_review_copy(
        &copies,
        &mkreq(&data, &work, "task_e6", "agent_r", 1, 65536),
    )
    .expect("at file size accepted");
    assert_eq!(copy.copied_bytes, 6);
    assert_eq!(
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds"),
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    assert_eq!(
        std::fs::symlink_metadata(&copy.root_dir)
            .err()
            .map(|error| error.kind()),
        Some(std::io::ErrorKind::NotFound)
    );
    let copy = create_review_copy(
        &copies,
        &mkreq(&data, &work, "task_e7", "agent_r", 1, 65536),
    )
    .expect("above file size accepted");
    assert_eq!(copy.copied_bytes, 6);
    assert_eq!(
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds"),
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    assert_eq!(
        std::fs::symlink_metadata(&copy.root_dir)
            .err()
            .map(|error| error.kind()),
        Some(std::io::ErrorKind::NotFound)
    );
    rm(&data);
    rm(&work);
    let base = fresh_dir("edge-tree");
    let tree_data = base.join("data");
    let tree_work = base.join("worker");
    std::fs::create_dir_all(&tree_work).expect("test work");
    std::fs::write(tree_work.join("z-target"), "z").expect("test target");
    plant_archive_link(Path::new("z-target"), &tree_work.join("a-link"), false);
    std::fs::write(tree_work.join("b-large"), "123456").expect("test large");
    let error = create_review_copy(
        &copies,
        &mkreq(&tree_data, &tree_work, "task_e3", "agent_r", 1, 6),
    )
    .expect_err("tree above limit refused");
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    let copy = create_review_copy(
        &copies,
        &mkreq(&tree_data, &tree_work, "task_e4", "agent_r", 1, 65536),
    )
    .expect("tree at limit accepted");
    assert_eq!(copy.copied_bytes, 7);
    assert_eq!(
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds"),
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    assert_eq!(
        std::fs::symlink_metadata(&copy.root_dir)
            .err()
            .map(|error| error.kind()),
        Some(std::io::ErrorKind::NotFound)
    );
    let copy = create_review_copy(
        &copies,
        &mkreq(&tree_data, &tree_work, "task_e5", "agent_r", 1, 65536),
    )
    .expect("tree below limit accepted");
    assert_eq!(copy.copied_bytes, 7);
    assert_eq!(
        remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict).expect("removal succeeds"),
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    assert_eq!(
        std::fs::symlink_metadata(&copy.root_dir)
            .err()
            .map(|error| error.kind()),
        Some(std::io::ErrorKind::NotFound)
    );
    rm(&base);
}

#[test]
fn t_edge_expire_invalid() {
    let state = make_state();
    let copies = copies_of(&state);
    let error = expire_review_copy(&copies, "", CopyRemovalReason::Timeout, None)
        .expect_err("empty task refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let error = expire_review_copy(&copies, "   ", CopyRemovalReason::Timeout, None)
        .expect_err("blank task refused");
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn t_edge_expire_unknown() {
    let state = make_state();
    let copies = copies_of(&state);
    assert!(
        expire_review_copy(&copies, "task_unknown", CopyRemovalReason::Timeout, None)
            .expect("unknown task")
            .is_none()
    );
    assert!(
        expire_review_copy(&copies, "task_tâche_☃", CopyRemovalReason::Timeout, None)
            .expect("non-ascii unknown task")
            .is_none()
    );
    let mut fields = BTreeMap::new();
    fields.insert("status".to_string(), JsonValue::String("open".to_string()));
    state
        .store
        .insert(
            "tasks",
            &wefton_state_ports::store::InsertRecord {
                id: "task_bare".to_string(),
                fields,
            },
        )
        .expect("test bare task");
    assert!(
        expire_review_copy(&copies, "task_bare", CopyRemovalReason::Timeout, None)
            .expect("task without copy")
            .is_none()
    );
}

#[test]
fn t_edge_expire_expected_dir_mismatch() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let mut copy = create_ok(&state, &data, &work, "task_expected", "agent_r", 1);
    attach(&state, "task_expected", &copy);
    let copies = copies_of(&state);
    let expected = copy.dir.with_extension("old");
    let result = expire_review_copy(
        &copies,
        "task_expected",
        CopyRemovalReason::Timeout,
        Some(&expected),
    )
    .expect("mismatch is a no-op");
    assert!(result.is_none());
    assert!(copy.root_dir.exists());
    assert!(task_review_copy(&state, "task_expected").is_some());
    assert!(audit_data(&state, "review.copy_expired").is_empty());
    assert!(audit_data(&state, "review.copy_removed").is_empty());
    copy.isolation.directories.clear();
    let error = remove_review_copy(&copies_of(&state), &copy, CopyRemovalReason::Verdict)
        .expect_err("missing isolation refused");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.message,
        "Review copy cleanup refused: cleanup envelope was replaced"
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("envelope_replaced".to_string()))
    );
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("review.md")).expect("copy remains"),
        "reviewed"
    );
    rm(&data);
    rm(&work);
}

#[test]
fn t_edge_create_rejects_symlink_worktree() {
    if !crate::review_copy_fakes::probe::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    std::fs::create_dir_all(&data).expect("test data directory");
    let alias = data.join("worktree-link");
    plant_link(&work, &alias, true).expect("test worktree link");
    let copies = copies_of(&state);
    let error = create_review_copy(
        &copies,
        &mkreq(&data, &alias, "task_link", "agent_r", 1, 1024 * 1024),
    )
    .expect_err("worktree link refused");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("source_symlink".to_string()))
    );
    rm(&data);
    rm(&work);
}

#[cfg(windows)]
#[test]
fn t_edge_create_rejects_junction_worktree() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    std::fs::create_dir_all(&data).expect("test data directory");
    let alias = data.join("worktree-junction");
    plant_junction(&work, &alias).expect("test worktree junction");
    let copies = copies_of(&state);
    let error = create_review_copy(
        &copies,
        &mkreq(&data, &alias, "task_junction", "agent_r", 1, 1024 * 1024),
    )
    .expect_err("worktree junction refused");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("source_symlink".to_string()))
    );
    assert_eq!(
        std::fs::read_to_string(work.join("review.md")).expect("worker remains"),
        "reviewed"
    );
    rm(&data);
    rm(&work);
}

#[cfg(windows)]
#[test]
fn t_edge_expire_rejects_junction_escape() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_junction_expire", "agent_r", 1);
    let root = data.join("review-copies");
    plant_junction(&work, &root.join("escape")).expect("test escape junction");
    let mut probe = probe_copy(root.join("escape").join("review.md"), copy.tmp_dir.clone());
    probe.root_dir = copy.root_dir.clone();
    attach(&state, "task_junction_expire", &probe);
    let copies = copies_of(&state);
    let error = expire_review_copy(
        &copies,
        "task_junction_expire",
        CopyRemovalReason::Timeout,
        None,
    )
    .expect_err("junction expiry refused");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("outside_root".to_string()))
    );
    assert_eq!(
        std::fs::read_to_string(work.join("review.md")).expect("worker remains"),
        "reviewed"
    );
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("review.md")).expect("copy remains"),
        "reviewed"
    );
    rm(&data);
    rm(&work);
}

#[test]
fn t_edge_expire_expected_dir_other_paths() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_expected_paths", "agent_r", 1);
    attach(&state, "task_expected_paths", &copy);
    let copies = copies_of(&state);
    let missing = data.join("missing-copy");
    for expected in [
        Path::new(""),
        Path::new("   "),
        Path::new("tâche"),
        missing.as_path(),
    ] {
        let result = expire_review_copy(
            &copies,
            "task_expected_paths",
            CopyRemovalReason::Timeout,
            Some(expected),
        )
        .expect("unmatched expected directory");
        assert_eq!(result, None);
        assert!(matches!(
            task_review_copy(&state, "task_expected_paths"),
            Some(JsonValue::Object(fields))
                if fields.get("dir")
                    == Some(&JsonValue::String(copy.dir.to_string_lossy().into_owned()))
        ));
        assert_eq!(
            std::fs::read_to_string(copy.dir.join("review.md")).expect("copy file"),
            "reviewed"
        );
    }
    rm(&data);
    rm(&work);
}

#[test]
fn t_edge_copy_hardlinked_file_copied_as_content() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("control.txt", "safe"), ("linked.txt", "secret")]);
    let outside = fresh_dir("hardlink");
    fake_hard_link(work.join("linked.txt"), outside.join("other")).expect("create hardlink");
    let copy = create_ok(&state, &data, &work, "task_hardlink", "agent_r", 1);
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("control.txt")).expect("control file"),
        "safe"
    );
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("linked.txt")).expect("linked file"),
        "secret"
    );
    assert_eq!(copy.skipped_symlinks, Vec::<String>::new());
    assert_eq!(copy.copied_bytes, 10);
    assert_eq!(
        std::fs::read_to_string(outside.join("other")).expect("outside intact"),
        "secret"
    );
    rm(&data);
    rm(&work);
    rm(&outside);
}

#[test]
fn removal_audit_finds_the_task_and_reviewer_of_an_earlier_part() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let first = create_ok(&state, &data, &work, "task_parts", "agent_first", 1);
    attach(&state, "task_parts", &first);
    let last_value = JsonValue::Object(BTreeMap::from([
        ("dir".into(), JsonValue::String("other-part".into())),
        (
            "reviewerAgentId".into(),
            JsonValue::String("agent_last".into()),
        ),
    ]));
    state
        .store
        .update("tasks", "task_parts", None, &mut |row| {
            let first_value = row
                .fields
                .insert("reviewCopy".into(), last_value.clone())
                .unwrap();
            let part = JsonValue::Object(BTreeMap::from([("copy".into(), first_value)]));
            row.fields.insert(
                "reviewPartsRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            );
            row.fields.insert(
                "reviewParts".into(),
                JsonValue::Object(BTreeMap::from([("p1".into(), part)])),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    remove_review_copy(&copies_of(&state), &first, CopyRemovalReason::Verdict).unwrap();
    let events = audit_data(&state, "review.copy_removed");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0, "task:task_parts");
    assert_eq!(
        events[0].1["reviewerAgentId"],
        JsonValue::String("agent_first".into())
    );
}

#[test]
fn t_edge_remove_missing_project_scope_refused() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_scope", "agent_r", 1);
    let removal = remove_review_copy(&copies_of(&state), &copy, CopyRemovalReason::Verdict)
        .expect("nonempty project removal succeeds");
    assert_eq!(
        removal,
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None,
        }
    );
    assert!(!copy.root_dir.exists());
    assert_eq!(
        std::fs::read_to_string(work.join("review.md")).expect("worker remains"),
        "reviewed"
    );
    assert!(
        audit_data(&state, "review.copy_removed")
            == vec![(
                "project:review".to_string(),
                BTreeMap::from([
                    ("reason".into(), JsonValue::String("verdict".into())),
                    ("projectId".into(), JsonValue::String("test-project".into())),
                    (
                        "copyDir".into(),
                        JsonValue::String(copy.dir.to_string_lossy().into_owned())
                    ),
                    (
                        "reviewerAgentId".into(),
                        JsonValue::String("agent_r".into())
                    ),
                ])
            )],
        "removal audit matches"
    );
    assert!(!data.join("review-copies-retained").exists());
    rm(&data);
    rm(&work);
}

#[test]
fn t_edge_sweep_unowned_envelope_refused() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let envelope = data.join("review-copies/isolated-review-unknown");
    std::fs::create_dir_all(&envelope).expect("unknown envelope");
    std::fs::write(envelope.join("keep"), "present").expect("unknown file");
    let error = sweep_stale_review_copies(
        &copies_of(&state),
        &SweepRequest {
            data_dir: data.clone(),
            max_age_ms: 0,
            now: fixed_now(),
            dry_run: false,
        },
    )
    .expect_err("missing project scope refused");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("project_scope_unavailable".to_string()))
    );
    assert_eq!(
        std::fs::read_to_string(envelope.join("keep")).expect("unknown file remains"),
        "present"
    );
    assert!(!data.join("review-copies-retained").exists());
    assert!(audit_data(&state, "review.copy_removed").is_empty());
    assert!(audit_data(&state, "review.copy_retained").is_empty());
    rm(&data);
    rm(&work);
}

#[cfg(unix)]
#[test]
fn t_edge_copy_unrepresentable_name_refused() {
    // A110: a backslash and a colon are ordinary on Linux, so the copy
    // holds the name; only `..`, absolute names and `.git` stay refused.
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("literal\\name:part", "reviewed")]);
    let copies = copies_of(&state);
    let copy = create_review_copy(
        &copies,
        &mkreq(&data, &work, "task_literal", "agent_r", 1, 1024 * 1024),
    )
    .expect("backslash and colon names are copied on Linux");
    assert_eq!(
        std::fs::read(copy.dir.join("literal\\name:part")).expect("copied file"),
        b"reviewed"
    );
    rm(&data);
    rm(&work);
}

#[cfg(unix)]
#[test]
fn t_edge_copy_non_utf8_name_refused_loudly() {
    // The packet names bytes the copy cannot hold; the copy refuses
    // loudly with the reason instead of skipping or crashing.
    use std::os::unix::ffi::OsStrExt;
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("ok.txt", "ok")]);
    let raw = std::ffi::OsStr::from_bytes(b"\xff\xfe.bin");
    std::fs::write(work.join(raw), b"\x00").expect("raw name");
    let copies = copies_of(&state);
    let error = create_review_copy(
        &copies,
        &mkreq(&data, &work, "task_rawname", "agent_r", 1, 1024 * 1024),
    )
    .expect_err("non-UTF-8 copy name refused");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("review_copy_name_refused".to_string()))
    );
    rm(&data);
    rm(&work);
}

#[test]
fn t_edge_copy_content_control() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("hello.txt", "hello\n")]);
    let copy = create_ok(&state, &data, &work, "task_copy_control", "agent_r", 1);
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("hello.txt")).expect("copied file"),
        "hello\n"
    );
    assert_eq!(copy.copied_bytes, 6);
    assert!(!copy.dir.join(".git").exists());
    rm(&data);
    rm(&work);
}

#[test]
fn t_edge_expire_project_scope_refused() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let copy = create_ok(&state, &data, &work, "task_expire_scope", "agent_r", 1);
    attach(&state, "task_expire_scope", &copy);
    let removal = expire_review_copy(
        &copies_of(&state),
        "task_expire_scope",
        CopyRemovalReason::Timeout,
        Some(&copy.dir),
    )
    .expect("expiry succeeds")
    .expect("copy was attached");
    assert_eq!(
        removal,
        wefton_review::review_copy::CopyRemoval {
            removed: true,
            retained: None
        }
    );
    assert!(
        task_review_copy(&state, "task_expire_scope") == Some(JsonValue::Null),
        "expired task copy is null"
    );
    assert_eq!(
        std::fs::symlink_metadata(&copy.root_dir)
            .err()
            .map(|error| error.kind()),
        Some(std::io::ErrorKind::NotFound)
    );
    assert_eq!(
        std::fs::read_to_string(work.join("review.md")).expect("worker remains"),
        "reviewed"
    );
    assert_eq!(
        audit_reasons(&state, "review.copy_removed"),
        vec!["timeout".to_string()]
    );
    assert_eq!(
        audit_reasons(&state, "review.copy_expired"),
        vec!["timeout".to_string()]
    );
    assert!(!data.join("review-copies-retained").exists());
    rm(&data);
    rm(&work);
}

#[test]
fn t_edge_unverified_scope_blocks_create() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    for project in ["", " ", "tâche", "unknown-project"] {
        let ports: std::sync::Arc<dyn wefton_state_ports::store::StatePorts> = state.clone();
        let copies = wefton_review::review_copy::review_copies(
            ports,
            project.to_string(),
            std::sync::Arc::new(FakeClock),
        );
        let error = create_review_copy(
            &copies,
            &mkreq(&data, &work, "task_scope", "reviewer", 1, 1024 * 1024),
        )
        .expect_err("unverified owner refused");
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("project_scope_unavailable".to_string()))
        );
        assert!(!data.join("review-copies").exists());
        assert_eq!(
            std::fs::read_to_string(work.join("review.md")).expect("worker file"),
            "reviewed"
        );
        assert_eq!(
            state
                .store
                .list("review_copy_bindings", &|_| true)
                .expect("bindings")
                .len(),
            0
        );
    }
    rm(&data);
    rm(&work);
}

#[test]
fn t_edge_unverified_scope_blocks_removal_expiry_while_sweep_skips_open() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    pin_data_root(&data);
    let envelope = data.join("review-copies/candidate");
    let dir = envelope.join("work/files");
    let tmp = envelope.join("scratch/files");
    std::fs::create_dir_all(&dir).expect("candidate directory");
    std::fs::create_dir_all(&tmp).expect("scratch directory");
    std::fs::write(dir.join("review.md"), "reviewed").expect("candidate file");
    let mut copy = probe_copy(dir.clone(), tmp);
    copy.root_dir = envelope.clone();
    attach(&state, "task_scope", &copy);
    let attached = task_review_copy(&state, "task_scope");
    let copies = copies_of(&state);
    let removal = remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict)
        .expect_err("unverified removal refused");
    assert_eq!(removal.code, ErrorCode::Forbidden);
    let expiry = expire_review_copy(
        &copies,
        "task_scope",
        CopyRemovalReason::Timeout,
        Some(&dir),
    )
    .expect_err("unverified expiry refused");
    assert_eq!(expiry.code, ErrorCode::Forbidden);
    for error in [&removal, &expiry] {
        assert_eq!(
            error.message,
            "Review copy cleanup refused: cleanup envelope was replaced"
        );
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("envelope_replaced".to_string()))
        );
    }

    let sweep = sweep_stale_review_copies(
        &copies,
        &SweepRequest {
            data_dir: data.clone(),
            max_age_ms: 0,
            now: fixed_now(),
            dry_run: false,
        },
    )
    .expect("sweep runs with verified scope");
    assert!(sweep.removed.is_empty());
    assert!(sweep.retained.is_empty());
    assert_eq!(sweep.skipped, vec![envelope.clone()]);
    assert_eq!(task_review_copy(&state, "task_scope"), attached);
    assert_eq!(
        std::fs::read_to_string(dir.join("review.md")).expect("candidate remains"),
        "reviewed"
    );
    assert!(!data.join("review-copies-retained").exists());
    assert!(audit_data(&state, "review.copy_removed").is_empty());
    assert!(audit_data(&state, "review.copy_expired").is_empty());
    rm(&data);
    rm(&work);
}

#[test]
fn t_edge_create_commits_project_binding() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    assert!(
        state
            .store
            .list("review_copy_bindings", &|_| true)
            .expect("bindings")
            .is_empty()
    );
    let copy = create_ok(&state, &data, &work, "task_bound", "agent_r", 1);
    let rows = state
        .store
        .list("review_copy_bindings", &|_| true)
        .expect("bindings");
    assert_eq!(rows.len(), 1);
    let name = copy
        .root_dir
        .file_name()
        .expect("envelope name")
        .to_str()
        .expect("UTF-8 name");
    let mut bytes = Vec::new();
    for value in ["test-project", name] {
        bytes.extend_from_slice(&(value.len() as u64).to_be_bytes());
        bytes.extend_from_slice(value.as_bytes());
    }
    let mut expected = String::new();
    for byte in bytes {
        use std::fmt::Write;
        write!(&mut expected, "{byte:02x}").expect("hex key");
    }
    assert_eq!(rows[0].id, expected);
    assert_eq!(rows[0].version, 2);
    assert_eq!(
        rows[0].fields.get("project_id"),
        Some(&JsonValue::String("test-project".to_string()))
    );
    assert_eq!(
        rows[0].fields.get("task_id"),
        Some(&JsonValue::String("task_bound".to_string()))
    );
    assert!(
        rows[0].fields.get("copy_id") == Some(&JsonValue::String(name.to_string())),
        "binding copy ID must match the envelope name"
    );
    assert_eq!(
        rows[0].fields.get("state"),
        Some(&JsonValue::String("active".to_string()))
    );
    let Some(JsonValue::Object(parent)) = rows[0].fields.get("review_copies_identity") else {
        panic!("binding parent identity missing");
    };
    let Some(JsonValue::Object(envelope)) = rows[0].fields.get("envelope_identity") else {
        panic!("binding envelope identity missing");
    };
    assert!(
        parent.get("inode")
            == Some(&JsonValue::Number(
                wefton_foundation::core_error::JsonNumber::Unsigned(
                    copy.isolation.directories[0].identity.inode,
                )
            )),
        "binding parent inode must match the copy identity"
    );
    assert!(
        envelope.get("inode")
            == Some(&JsonValue::Number(
                wefton_foundation::core_error::JsonNumber::Unsigned(
                    copy.isolation.directories[1].identity.inode,
                )
            )),
        "binding envelope inode must match the copy identity"
    );
    assert!(matches!(
        rows[0].fields.get("data_root_identity"),
        Some(JsonValue::Object(_))
    ));
    assert!(
        matches!(rows[0].fields.get("isolation_directories"), Some(JsonValue::Array(dirs)) if dirs.len() == 2)
    );
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("review.md")).expect("copy file"),
        "reviewed"
    );
    rm(&data);
    rm(&work);
}

#[test]
fn t_edge_create_binding_cas_conflict() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    conflict_next_binding_update(&state);
    let copies = copies_of(&state);
    let error = create_review_copy(
        &copies,
        &mkreq(&data, &work, "task_conflict", "agent_r", 1, 1024 * 1024),
    )
    .expect_err("binding conflict refused");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        std::fs::read_dir(data.join("review-copies"))
            .expect("copy root")
            .count(),
        0
    );
    assert_eq!(
        std::fs::read_to_string(work.join("review.md")).expect("worker file"),
        "reviewed"
    );
    // A116: the failed commit leaves no `preparing` row behind.
    let rows = state
        .store
        .list("review_copy_bindings", &|_| true)
        .expect("bindings");
    assert!(rows.is_empty(), "no preparing row stays: {rows:?}");
    let next = create_ok(&state, &data, &work, "task_retry", "agent_r", 1);
    let rows = state
        .store
        .list("review_copy_bindings", &|_| true)
        .expect("bindings");
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].fields.get("state"),
        Some(&JsonValue::String("active".to_string()))
    );
    assert_eq!(
        rows[0].fields.get("envelope_name"),
        Some(&JsonValue::String(
            next.root_dir
                .file_name()
                .expect("name")
                .to_string_lossy()
                .into_owned()
        ))
    );
    rm(&data);
    rm(&work);
}

#[test]
fn t_edge_create_pinned_root_mismatch() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let other = fresh_dir("other-data-root");
    let request = mkreq(&other, &work, "task_other_root", "agent_r", 1, 1024 * 1024);
    pin_data_root(&data);
    let error =
        create_review_copy(&copies_of(&state), &request).expect_err("root mismatch refused");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("data_dir_mismatch".to_string()))
    );
    assert!(!data.join("review-copies").exists());
    assert!(!other.join("review-copies").exists());
    assert!(
        state
            .store
            .list("review_copy_bindings", &|_| true)
            .expect("bindings")
            .is_empty()
    );
    rm(&data);
    rm(&work);
    rm(&other);
}

#[test]
fn t_edge_create_pinned_data_alias() {
    if !crate::review_copy_fakes::probe::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let state = make_state();
    let base = fresh_dir("pinned-alias");
    let data = base.join("data");
    let work = base.join("worker");
    std::fs::create_dir_all(&data).expect("data root");
    std::fs::create_dir_all(&work).expect("worktree");
    std::fs::write(work.join("review.md"), "reviewed").expect("worker file");
    let alias = base.join("alias");
    plant_link(&data, &alias, true).expect("data alias");
    let request = mkreq(&alias, &work, "task_alias_bound", "agent_r", 1, 1024 * 1024);
    pin_data_root(&data);
    let copy = create_review_copy(&copies_of(&state), &request).expect("alias accepted");
    let actual_data = std::fs::canonicalize(&data).expect("resolved data");
    let actual_root = std::fs::canonicalize(&copy.root_dir).expect("resolved copy root");
    assert!(actual_root.starts_with(&actual_data));
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("review.md")).expect("copy file"),
        "reviewed"
    );
    assert_eq!(
        state
            .store
            .list("review_copy_bindings", &|_| true)
            .expect("bindings")
            .len(),
        1
    );
    rm(&base);
}

#[test]
fn t_edge_create_separate_project_bindings() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let first = create_ok(&state, &data, &work, "task_one", "agent_r", 1);
    let ports: std::sync::Arc<dyn wefton_state_ports::store::StatePorts> = state.clone();
    let other = wefton_review::review_copy::archive_copy::review_copies_with_git(
        ports,
        "other-project".to_string(),
        std::sync::Arc::new(FakeClock),
        std::sync::Arc::new(FakeGit),
    );
    let second = create_review_copy(
        &other,
        &mkreq(&data, &work, "task_two", "agent_r", 1, 1024 * 1024),
    )
    .expect("other project copy");
    assert_ne!(first.root_dir, second.root_dir);
    let first_rows = state
        .store
        .list("review_copy_bindings", &|_| true)
        .expect("first bindings");
    let second_rows = state
        .other_store
        .list("review_copy_bindings", &|_| true)
        .expect("other bindings");
    assert_eq!(first_rows.len(), 1);
    assert_eq!(second_rows.len(), 1);
    assert_eq!(
        first_rows[0].fields.get("project_id"),
        Some(&JsonValue::String("test-project".to_string()))
    );
    assert_eq!(
        second_rows[0].fields.get("project_id"),
        Some(&JsonValue::String("other-project".to_string()))
    );
    assert_ne!(first_rows[0].id, second_rows[0].id);
    assert_eq!(
        std::fs::read_to_string(first.dir.join("review.md")).expect("first copy"),
        "reviewed"
    );
    assert_eq!(
        std::fs::read_to_string(second.dir.join("review.md")).expect("second copy"),
        "reviewed"
    );
    rm(&data);
    rm(&work);
}

#[test]
fn t_fake_boundary_refuses_redirect_before_read() {
    let base = fresh_dir("fake-read-redirect");
    let source = base.join("source");
    let outside = base.join("outside");
    std::fs::create_dir_all(&source).expect("source directory");
    std::fs::write(source.join("value"), "worker").expect("worker file");
    std::fs::write(&outside, "outside-sentinel").expect("outside file");
    for bounded in [false, true] {
        watch_outside_reads(&source, &outside);
        redirect_next_read_outside();
        let error = fake_boundary_read(&source, Path::new("value"), bounded)
            .expect_err("outside redirect must be refused");
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(outside_read_attempts(), 0, "outside must not be read");
        assert_eq!(outside_bytes_read(), 0, "outside bytes must not be read");
    }
    rm(&base);
}

#[test]
fn t_fake_boundary_counts_injected_outside_read() {
    let base = fresh_dir("fake-read-counter");
    let source = base.join("source");
    let outside = base.join("outside");
    std::fs::create_dir_all(&source).expect("source directory");
    std::fs::write(source.join("value"), "worker").expect("worker file");
    std::fs::write(&outside, "outside-sentinel").expect("outside file");
    for bounded in [false, true] {
        watch_outside_reads(&source, &outside);
        inject_next_outside_read();
        let error = fake_boundary_read(&source, Path::new("value"), bounded)
            .expect_err("injected outside read must be refused");
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(outside_read_attempts(), 1, "outside read must be observed");
        assert_eq!(outside_bytes_read(), "outside-sentinel".len());
    }
    rm(&base);
}

#[test]
fn t_fake_boundary_refuses_watched_value_swap_before_open() {
    let base = fresh_dir("fake-read-value-swap");
    let source = base.join("source");
    let value = source.join("value");
    let saved = source.join("value.saved");
    let outside = base.join("outside");
    std::fs::create_dir_all(&source).expect("source directory");
    std::fs::write(&value, "worker").expect("worker file");
    std::fs::write(&outside, "outside-sentinel").expect("outside file");
    for bounded in [false, true] {
        watch_outside_reads(&source, &outside);
        fake_rename(&value, &saved).expect("save worker");
        fake_rename(&outside, &value).expect("move outside into source");
        let error = fake_boundary_read(&source, Path::new("value"), bounded)
            .expect_err("watched value must be refused before opening");
        assert_eq!(error.code, ErrorCode::Forbidden);
        assert_eq!(outside_read_attempts(), 0, "outside must not be read");
        assert_eq!(outside_bytes_read(), 0, "outside bytes must not be read");
        fake_rename(&value, &outside).expect("restore outside");
        fake_rename(&saved, &value).expect("restore worker");
    }
    rm(&base);
}

#[test]
fn t_edge_unbound_project_refuses_before_port_access() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    let request = mkreq(&data, &work, "task_unbound", "reviewer", 1, 1024 * 1024);
    let mut invalid_request = request.clone();
    invalid_request.task_id.clear();
    let copy = probe_copy(
        data.join("review-copies/work"),
        data.join("review-copies/tmp"),
    );
    for project in [String::new(), "  ".to_string()] {
        let ports: std::sync::Arc<dyn wefton_state_ports::store::StatePorts> = state.clone();
        let copies = wefton_review::review_copy::review_copies(
            ports,
            project,
            std::sync::Arc::new(FakeClock),
        );
        let errors = [
            create_review_copy(&copies, &request).expect_err("unbound create refused"),
            create_review_copy(&copies, &invalid_request)
                .expect_err("unbound invalid create refused"),
            remove_review_copy(&copies, &copy, CopyRemovalReason::Verdict)
                .expect_err("unbound removal refused"),
            expire_review_copy(&copies, "", CopyRemovalReason::Timeout, None)
                .expect_err("unbound expiry refused"),
            expire_review_copy(&copies, "missing", CopyRemovalReason::Timeout, None)
                .expect_err("unbound unknown expiry refused"),
            sweep_stale_review_copies(
                &copies,
                &SweepRequest {
                    data_dir: data.clone(),
                    max_age_ms: 0,
                    now: fixed_now(),
                    dry_run: false,
                },
            )
            .expect_err("unbound sweep refused"),
        ];
        for error in errors {
            assert_eq!(error.code, ErrorCode::Forbidden);
            assert!(
                error.details.get("reason")
                    == Some(&JsonValue::String("project_scope_unavailable".to_string())),
                "unbound refusal must identify unavailable project scope"
            );
        }
        assert_eq!(
            state
                .port_accesses
                .load(std::sync::atomic::Ordering::SeqCst),
            0,
            "unbound operations must not access any state port"
        );
        assert!(!data.join("review-copies").exists());
        assert_eq!(
            std::fs::read_to_string(work.join("review.md")).expect("worker file"),
            "reviewed"
        );
    }
    rm(&data);
    rm(&work);
}

#[cfg(windows)]
fn unicode_absolute_link_copy() {
    let state = make_state();
    let base = fresh_dir("absolute-unicode");
    let data = base.join("data");
    let work = base.join("Ä").join("worker");
    std::fs::create_dir_all(&work).expect("fixture worktree");
    std::fs::write(work.join("value"), "reviewed").expect("fixture file");
    let target = base.join("ä").join("worker").join("value");
    plant_archive_link(&target, &work.join("alias"), false);
    let copy = create_review_copy(
        &copies_of(&state),
        &mkreq(
            &data,
            &work,
            "task_absolute_unicode",
            "agent_r",
            1,
            1024 * 1024,
        ),
    )
    .expect("copy created");
    if copy.skipped_symlinks.is_empty() {
        assert_copied_link(&copy.dir.join("alias"), "value");
    } else {
        assert_eq!(copy.skipped_symlinks, vec!["alias"]);
        assert_skipped_file_link(&copy, "alias", "value", b"reviewed");
    }
    rm(&base);
}

#[cfg(unix)]
#[test]
fn absolute_link_keeps_a_literal_backslash_after_a_parent_step() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[
        (r"a\b", "literal"),
        ("a/b", "nested"),
        ("a/nested/leaf", "leaf"),
    ]);
    let root = work.canonicalize().unwrap();
    for (name, suffix) in [("direct", r"a\b"), ("parent", r"a/../a\b")] {
        plant_archive_link(&root.join(suffix), &work.join("a").join(name), false);
    }
    plant_archive_link(Path::new("a/nested"), &work.join("alias"), true);
    plant_archive_link(&root.join(r"alias/../a\b"), &work.join("ambiguous"), false);
    plant_archive_link(&root.join(r"missing/../a\b"), &work.join("broken"), false);
    let copy = create_ok(&state, &data, &work, "task_link", "agent_r", 1);
    for name in ["ambiguous", "broken"] {
        assert!(!copy.dir.join(name).is_symlink());
    }
    for name in ["direct", "parent"] {
        let alias = copy.dir.join("a").join(name);
        assert_eq!(std::fs::read_to_string(alias).unwrap(), "literal");
    }
}

#[test]
fn w1_absolute_link_inside_tree_is_kept() {
    if !crate::review_copy_fakes::probe::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let state = make_state();
    let base = fresh_dir("absolute-links");
    let data = base.join("data");
    let work = base.join("worker");
    std::fs::create_dir_all(work.join("directory")).expect("fixture directory");
    std::fs::create_dir_all(&data).expect("fixture data");
    std::fs::write(work.join("file"), "reviewed").expect("fixture file");
    std::fs::write(work.join("directory/value"), "nested").expect("fixture nested file");
    #[cfg(windows)]
    let target_root = std::path::PathBuf::from(work.to_string_lossy().to_ascii_uppercase());
    #[cfg(not(windows))]
    let target_root = work.clone();
    #[cfg(unix)]
    {
        std::fs::write(work.join(r"dir\file"), "literal").unwrap();
        plant_archive_link(
            &work.join(r"directory/../dir\file"),
            &work.join("literal"),
            false,
        );
    }
    plant_archive_link(&target_root.join("file"), &work.join("file-link"), false);
    plant_archive_link(&target_root.join("directory"), &work.join("dir-link"), true);
    plant_archive_link(&data, &work.join("outside-link"), true);
    let copy = create_review_copy(
        &copies_of(&state),
        &mkreq(&data, &work, "task_absolute", "agent_r", 1, 1024 * 1024),
    )
    .expect("copy created");
    #[cfg(unix)]
    assert_eq!(std::fs::read(copy.dir.join("literal")).unwrap(), b"literal");
    if copy.skipped_symlinks.contains(&"file-link".to_string()) {
        assert_eq!(copy.skipped_symlinks, vec!["file-link", "outside-link"]);
        assert_skipped_file_link(&copy, "file-link", "file", b"reviewed");
    } else {
        assert_eq!(copy.skipped_symlinks, vec!["outside-link"]);
        assert_copied_link(&copy.dir.join("file-link"), "file");
        assert_eq!(
            std::fs::read(copy.dir.join("file-link")).expect("copied file link"),
            b"reviewed"
        );
    }
    assert_copied_link(&copy.dir.join("dir-link"), "directory");
    assert_eq!(
        std::fs::read_to_string(copy.dir.join("dir-link/value")).expect("copied directory link"),
        "nested"
    );
    #[cfg(windows)]
    unicode_absolute_link_copy();
    rm(&base);
}

#[test]
fn w1_absolute_directory_target() {
    if !crate::review_copy_fakes::probe::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let state = make_state();
    let base = fresh_dir("absolute-directory");
    let data = base.join("data");
    let work = base.join("worker");
    std::fs::create_dir_all(work.join("directory")).expect("fixture directory");
    std::fs::write(work.join("directory/value"), "nested").expect("fixture nested file");
    plant_archive_link(&work.join("directory"), &work.join("alias"), true);
    let copy = create_review_copy(
        &copies_of(&state),
        &mkreq(&data, &work, "task_absolute_dir", "agent_r", 1, 1024 * 1024),
    )
    .expect("copy created");
    assert!(copy.skipped_symlinks.is_empty());
    assert_copied_link(&copy.dir.join("alias"), "directory");
    #[cfg(windows)]
    unicode_absolute_link_copy();
    rm(&base);
}

#[test]
fn w1_absolute_outside_target() {
    if !crate::review_copy_fakes::probe::symlink_privilege_available() {
        eprintln!("SKIP symlink test without symlink privilege (os error 1314)");
        return;
    }
    let state = make_state();
    let base = fresh_dir("absolute-outside");
    let data = base.join("data");
    let work = base.join("worker");
    std::fs::create_dir_all(&work).expect("fixture worktree");
    std::fs::create_dir_all(&data).expect("fixture data");
    plant_archive_link(&data, &work.join("outside"), true);
    let copy = create_review_copy(
        &copies_of(&state),
        &mkreq(
            &data,
            &work,
            "task_absolute_outside",
            "agent_r",
            1,
            1024 * 1024,
        ),
    )
    .expect("copy created");
    assert_eq!(copy.skipped_symlinks, vec!["outside"]);
    assert!(std::fs::symlink_metadata(copy.dir.join("outside")).is_err());
    rm(&base);
}

fn seed_preparing(state: &FakeState, id: &str, envelope: &str, prepared_at_ms: u64) {
    state
        .store
        .insert(
            "review_copy_bindings",
            &InsertRecord {
                id: id.to_string(),
                fields: BTreeMap::from([
                    (
                        "state".to_string(),
                        JsonValue::String("preparing".to_string()),
                    ),
                    (
                        "envelope_name".to_string(),
                        JsonValue::String(envelope.to_string()),
                    ),
                    (
                        "prepared_at_ms".to_string(),
                        JsonValue::Number(JsonNumber::Unsigned(prepared_at_ms)),
                    ),
                ]),
            },
        )
        .expect("seed preparing row");
}

/// A116: the sweep removes `preparing` rows a dead process left, and keeps
/// rows of copies that run now.
#[test]
fn copytruth_a116_sweep_removes_quiet_preparing_rows() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    pin_data_root(&data);
    let now = SystemTime::now();
    let now_ms = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|age| age.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0);
    // Old stamp, no envelope: a dead process.
    seed_preparing(&state, "dead", "isolated-review-dead", 0);
    // Fresh stamp: a copy that runs now.
    seed_preparing(&state, "live", "isolated-review-live", now_ms);
    // Old stamp, but the envelope is touched now: still a live copy.
    seed_preparing(&state, "busy", "isolated-review-busy", 0);
    std::fs::create_dir_all(data.join("review-copies/isolated-review-busy"))
        .expect("busy envelope");
    let sweep = sweep_stale_review_copies(
        &copies_of(&state),
        &SweepRequest {
            data_dir: data.clone(),
            max_age_ms: 1000,
            now,
            dry_run: false,
        },
    )
    .expect("sweep runs");
    let mut rows: Vec<String> = state
        .store
        .list("review_copy_bindings", &|row| {
            matches!(
                row.fields.get("state"),
                Some(JsonValue::String(state)) if state == "preparing"
            )
        })
        .expect("bindings")
        .into_iter()
        .map(|row| row.id)
        .collect();
    rows.sort();
    assert_eq!(rows, vec!["busy".to_string(), "live".to_string()]);
    assert!(
        sweep
            .removed
            .iter()
            .any(|path| path.ends_with("isolated-review-dead")),
        "the dead row is reported removed: {sweep:?}"
    );
    rm(&data);
    rm(&work);
}

/// A `preparing` row without a stamp (kept or crashed
/// before the stamp existed) is quiet and old, yet the sweep skips it for
/// ever. The sheet says no `preparing` row stays for ever.
#[test]
fn break_p1_a116_sweep_removes_unstamped_quiet_preparing_rows() {
    let state = make_state();
    let (_base, data, work) = setup_tree(&[("review.md", "reviewed")]);
    pin_data_root(&data);
    let now = SystemTime::now();
    // No stamp, no envelope on disk: quiet since for ever.
    state
        .store
        .insert(
            "review_copy_bindings",
            &InsertRecord {
                id: "old".to_string(),
                fields: BTreeMap::from([
                    (
                        "state".to_string(),
                        JsonValue::String("preparing".to_string()),
                    ),
                    (
                        "envelope_name".to_string(),
                        JsonValue::String("isolated-review-old".to_string()),
                    ),
                ]),
            },
        )
        .expect("seed unstamped row");
    let sweep = sweep_stale_review_copies(
        &copies_of(&state),
        &SweepRequest {
            data_dir: data.clone(),
            max_age_ms: 1000,
            now,
            dry_run: false,
        },
    )
    .expect("sweep runs");
    let rows: Vec<String> = state
        .store
        .list("review_copy_bindings", &|row| {
            matches!(
                row.fields.get("state"),
                Some(JsonValue::String(state)) if state == "preparing"
            )
        })
        .expect("bindings")
        .into_iter()
        .map(|row| row.id)
        .collect();
    assert!(
        rows.is_empty(),
        "an unstamped quiet row is removed, not kept for ever: {rows:?} ({sweep:?})"
    );
    rm(&data);
    rm(&work);
}
