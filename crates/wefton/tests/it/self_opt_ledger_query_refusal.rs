//! ACCEPTANCE:

mod fs_guard {
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct FsBaseline {
        pub sentinel: Vec<u8>,
        pub entries: Vec<String>,
    }

    pub fn dir_entries(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    pub fn capture(dir: &std::path::Path, sentinel: &std::path::Path) -> FsBaseline {
        FsBaseline {
            sentinel: std::fs::read(sentinel).expect("read sentinel baseline"),
            entries: dir_entries(dir),
        }
    }

    pub fn assert_preserved(
        baseline: &FsBaseline,
        dir: &std::path::Path,
        sentinel: &std::path::Path,
    ) {
        assert_eq!(
            std::fs::read(sentinel).expect("read sentinel after call"),
            baseline.sentinel,
            "query must not modify the sentinel file"
        );
        assert_eq!(
            dir_entries(dir),
            baseline.entries,
            "query must not create or remove store-dir entries"
        );
    }
}

use std::time::{Duration, SystemTime};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_review::review::ledger_query::{LedgerPurposeFilter, LedgerQuery, query};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

fn assert_query_outcome(
    input: &LedgerQuery,
    result: &Result<
        wefton_review::review::ledger_query::LedgerQueryOutcome,
        wefton_foundation::core_error::WeftonError,
    >,
) {
    // Valid queries return pages; only narrow validation and the
    // out-of-contract archived/orphan scopes still refuse.
    let expected_error = if matches!(input.limit, Some(0 | 1001)) {
        Some((
            ErrorCode::InvalidInput,
            "ledger page limit must be between 1 and 1000",
            "invalid_limit",
        ))
    } else if input.archived {
        Some((
            ErrorCode::Unsupported,
            "archived ledger pages are not supported in this release",
            "ledger_archive_not_in_first_release",
        ))
    } else if input.orphan_findings {
        Some((
            ErrorCode::Unsupported,
            "orphan findings are not supported in this release",
            "ledger_orphans_not_in_first_release",
        ))
    } else if input.cursor.is_some() {
        Some((
            ErrorCode::InvalidInput,
            "invalid ledger cursor",
            "invalid_cursor",
        ))
    } else {
        None
    };
    match (expected_error, result) {
        (None, Ok(wefton_review::review::ledger_query::LedgerQueryOutcome::Page(page))) => {
            assert!(page.rows.is_empty());
            assert_eq!(page.stats.reviewed_tasks, 0);
            assert!(page.next_cursor.is_none());
            assert!(!page.archived);
        }
        (None, other) => panic!("valid query must return a page, got {other:?}"),
        (Some((code, message, reason)), Err(error)) => {
            assert_eq!(error.code, code);
            assert_eq!(error.message, message);
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String(reason.into()))
            );
        }
        (Some(_), Ok(_)) => panic!("invalid query must not return a page"),
    }
}

fn temp_dir_with_space_and_cjk() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("wefton ledger query 詞彙表 ")
        .tempdir()
        .expect("create temp dir");
    println!("temp dir: {}", dir.path().display());
    assert!(dir.path().is_absolute());
    dir
}

fn exercise_query_matrix(mut after_query: impl FnMut(usize, &std::path::Path, &std::path::Path)) {
    let temp = temp_dir_with_space_and_cjk();
    let project_dir = temp.path().join("projects").join("p1");
    std::fs::create_dir_all(&project_dir).expect("create project store directory");
    let dir = project_dir.as_path();
    let store = open_file_store(FileStoreOptions {
        dir: project_dir.clone(),
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    });

    let sentinel = dir.join("sentinel.txt");
    std::fs::write(&sentinel, b"sentinel-bytes").expect("write sentinel");
    std::fs::write(dir.join("existing.txt"), b"existing-bytes").expect("write existing entry");
    let baseline = fs_guard::capture(dir, &sentinel);
    let mut calls = 0;

    let now = SystemTime::now();
    let purposes = [
        LedgerPurposeFilter::Production,
        LedgerPurposeFilter::Evaluation,
        LedgerPurposeFilter::OptimizationReview,
        LedgerPurposeFilter::Historical,
        LedgerPurposeFilter::All,
    ];
    let limits: [Option<u32>; 5] = [None, Some(0), Some(1), Some(1000), Some(1001)];
    let cursors = [
        None,
        Some("not-a-cursor%%".to_owned()),
        Some(format!("v1:{}:0", "a".repeat(64))),
    ];
    let batches: [Option<String>; 2] = [None, Some("batch-1".to_string())];
    let actors: [Option<String>; 2] = [None, Some("actor-1".to_string())];

    for purpose in &purposes {
        for batch in &batches {
            for orphan_findings in [false, true] {
                for archived in [false, true] {
                    for cursor in &cursors {
                        for limit in limits {
                            for json in [false, true] {
                                for actor in &actors {
                                    let input = LedgerQuery {
                                        project_id: "p1".to_string(),
                                        task: None,
                                        batch: batch.clone(),
                                        purpose: purpose.clone(),
                                        orphan_findings,
                                        archived,
                                        cursor: cursor.clone(),
                                        limit,
                                        json,
                                        actor: actor.clone(),
                                    };
                                    let result = query(&input, now, &store);
                                    assert_query_outcome(&input, &result);
                                    calls += 1;
                                    after_query(calls, dir, &sentinel);
                                    fs_guard::assert_preserved(&baseline, dir, &sentinel);
                                    assert!(
                                        !matches!(
                                            &result,
                                            Ok(
                                                wefton_review::review::ledger_query::LedgerQueryOutcome::Pending { .. }
                                            )
                                        )
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fs_guard::assert_preserved(&baseline, dir, &sentinel);
}

#[test]
fn ledger_query_pages_without_mutating_store() {
    exercise_query_matrix(|_, _, _| {});
}

#[test]
fn ledger_fs_guard_detects_transient_change() {
    for mutation in ["sentinel", "created", "removed"] {
        let mut calls = 0;
        let detected = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            exercise_query_matrix(|call, dir, sentinel| {
                calls = call;
                match (call, mutation) {
                    (1, "sentinel") => {
                        std::fs::write(sentinel, b"changed-mid-run").expect("mutate sentinel");
                    }
                    (2, "sentinel") => {
                        std::fs::write(sentinel, b"sentinel-bytes").expect("restore sentinel");
                    }
                    (1, "created") => {
                        std::fs::write(dir.join("transient.txt"), b"x").expect("add entry");
                    }
                    (2, "created") => {
                        std::fs::remove_file(dir.join("transient.txt")).expect("remove entry");
                    }
                    (1, "removed") => {
                        std::fs::remove_file(dir.join("existing.txt"))
                            .expect("remove existing entry");
                    }
                    (2, "removed") => {
                        std::fs::write(dir.join("existing.txt"), b"existing-bytes")
                            .expect("restore existing entry");
                    }
                    _ => {}
                }
            });
        }));

        let panic = detected.expect_err("per-call guard must detect a transient filesystem change");
        let message = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .expect("guard assertion message");
        let expected = if mutation == "sentinel" {
            "query must not modify the sentinel file"
        } else {
            "query must not create or remove store-dir entries"
        };
        assert!(message.contains(expected), "unexpected panic: {message}");
        assert_eq!(
            calls, 1,
            "guard must fire before the next query restores {mutation}"
        );
    }
}
