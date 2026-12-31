//! ACCEPTANCE:
use std::cell::Cell;
use std::collections::BTreeSet;
use std::fs;
use std::sync::Barrier;
use std::time::{Duration, Instant};

use wefton_code_index::generations::{GenerationPublisher, PublishSpec, RepoIndexPaths, RepoLock};
use wefton_code_index::query::{FindRequest, FindSubcommand, execute_find_with_manual_clock};
use wefton_code_index::query_cursor::QueryStage;
use wefton_foundation::core_error::ErrorCode;

use crate::support::{ScratchDir, commit_all, find, init_git_repo, write_file};

#[test]
fn concurrent_legacy_migration_has_one_holder() {
    let tmp = ScratchDir::new("legacy-race");
    let paths = RepoIndexPaths::new(&tmp.path, "race").unwrap();
    fs::create_dir_all(paths.lock_file()).unwrap();
    let barrier = Barrier::new(3);
    let locks = std::thread::scope(|scope| {
        let threads = ["build", "prune", "overlay"].map(|purpose| {
            scope.spawn(|| {
                barrier.wait();
                RepoLock::acquire(&paths, purpose)
            })
        });
        threads.map(|t| t.join().unwrap())
    });
    assert_eq!(locks.iter().filter(|r| r.is_ok()).count(), 1);
    for err in locks.iter().filter_map(|r| r.as_ref().err()) {
        assert_eq!(err.code, ErrorCode::Conflict);
    }
    assert!(paths.lock_file().is_file());
    assert!(!fs::read_dir(&paths.repo_dir).unwrap().any(|e| {
        e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".lock-legacy-reclaim-")
    }));
}

#[test]
fn permanent_parser_failure_does_not_hide_later_matches() {
    let tmp = ScratchDir::new("bad-parser");
    for p in ["a.rs", "c.rs"] {
        write_file(&tmp.path, p, b"pub fn found() { found(); }");
    }
    write_file(
        &tmp.path,
        "b.rs",
        format!("{}{}", "{".repeat(600), "}".repeat(600)).as_bytes(),
    );
    for mode in [FindSubcommand::Symbol, FindSubcommand::Refs] {
        let mut req = FindRequest::new(mode, "found", "probe", tmp.path.join("absent"));
        req.worktree_root = Some(tmp.path.clone());
        let resp = find(&req).unwrap().envelope;
        let paths = resp["data"]["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["path"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(paths, ["a.rs", "c.rs"]);
        assert_eq!(resp["partial"], true);
        assert_eq!(resp["unscanned_paths"], serde_json::json!(["b.rs"]));
        assert!(resp["next_cursor"].is_null());
    }
}

#[test]
fn wide_directory_drains_under_same_live_limit() {
    let tmp = ScratchDir::new("wide");
    let mut req = FindRequest::new(FindSubcommand::Files, "", "wide", tmp.path.join("absent"));
    // Cross multiple directory blocks and force at least five continuations
    // plus a short final page, regardless of host speed.
    let mut expected = BTreeSet::new();
    for n in 0..=5 * req.max_live_files {
        let path = format!("file-{n:05}.txt");
        write_file(&tmp.path, &path, b"");
        expected.insert(path);
    }
    req.worktree_root = Some(tmp.path.clone());
    req.max_live_ms = 5;
    req.max_query_live_ms = Some(5);
    req.byte_budget = 64000;
    let mut cursors = BTreeSet::new();
    loop {
        // Charge the same amount per file on every page. The shared
        // deadline must stop us before either the file or byte cap.
        let clock = Cell::new(Instant::now());
        let resp = execute_find_with_manual_clock(
            &req,
            &clock,
            &mut |stage, _| {
                if stage == QueryStage::Merge {
                    clock.set(clock.get() + Duration::from_micros(25));
                }
            },
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
        )
        .unwrap();
        assert!(resp.encoded_json.len() <= req.byte_budget);
        let page = resp.envelope;
        let rows = page["data"]["results"].as_array().unwrap();
        assert!(!rows.is_empty(), "empty page at {:?}", req.cursor);
        assert!(rows.len() < req.max_live_files);
        assert_eq!(page["partial"], page["next_cursor"].is_string());
        for item in rows {
            assert!(
                expected.remove(item["path"].as_str().unwrap()),
                "repeat {item}"
            );
        }
        let Some(next) = page["next_cursor"].as_str() else {
            break;
        };
        assert!(cursors.insert(next.to_owned()), "stalled {next}");
        req.cursor = Some(next.to_owned());
    }
    assert!(cursors.len() >= 5);
    assert!(expected.is_empty(), "{} missing", expected.len());
}

fn publish_graph(paths: &RepoIndexPaths, count: usize) {
    let mut spec = PublishSpec::base("graph", &"1".repeat(40));
    spec.published_at_ms = Some(123);
    GenerationPublisher::publish(paths, &spec, |db| {
        db.execute_batch(&format!("
            INSERT INTO files VALUES (1,'root.rs','','','rust','I2',1,1,0),
                (100001,'a.rs','','','rust','I2',1,1,0), (100002,'last.rs','','','rust','I2',1,1,0);
            INSERT INTO definitions VALUES (1,1,'leaf','leaf','fn','',1,1,1);
            WITH RECURSIVE n(i) AS (SELECT 2 UNION ALL SELECT i+1 FROM n WHERE i < {count}+1)
            INSERT INTO files SELECT i,printf('中%05d.rs',i),'','','rust','I2',1,1,0 FROM n;
            INSERT INTO definitions SELECT file_id,file_id,'中',printf('函式:%05d',file_id),'fn','',1,1,1 FROM files WHERE file_id BETWEEN 2 AND {count}+1;
            INSERT INTO ref_sites SELECT symbol_id,file_id,'leaf','call','',symbol_id,1,1 FROM symbols WHERE symbol_id>1;
            INSERT INTO edges SELECT ref_id,ref_id,ref_id,1,'call','exact','high' FROM refs;
            INSERT INTO definitions VALUES (100001,100001,'top','top','fn','',1,1,1);
            INSERT INTO ref_sites VALUES (100001,100001,'中','call','',100001,1,1);
            INSERT INTO edges SELECT 100000+symbol_id,100001,100001,symbol_id,'call','exact','high'
            FROM symbols WHERE name='中';
            INSERT INTO edges SELECT 400000+ref_id,ref_id,ref_id,1,'call','name','lead' FROM refs WHERE ref_id<100001;
            INSERT INTO edges VALUES (300000,2,2,3,'call','exact','high');
            INSERT INTO ref_sites VALUES (100002,100002,'late','call','',NULL,1,1);
            INSERT INTO edges VALUES (300001,100002,NULL,{count}+1,'call','exact','high');
        ")).unwrap();
        Ok(())
    }).unwrap();
}

#[test]
fn impact_beyond_old_cap_and_interrupted_page_are_complete() {
    let tmp = ScratchDir::new("impact");
    let paths = RepoIndexPaths::new(&tmp.path, "graph").unwrap();
    publish_graph(&paths, 4100);
    let mut req = FindRequest::for_paths(FindSubcommand::Impact, "leaf", &paths);
    req.byte_budget = 64000;
    req.max_query_ms = Some(500);
    let mut expected = (2..=4101)
        .map(|i| format!("中{i:05}.rs"))
        .collect::<BTreeSet<_>>();
    expected.insert("a.rs".into());
    expected.insert("last.rs".into());
    let mut calls = 0;
    let mut cursors = BTreeSet::new();
    loop {
        let clock = Cell::new(Instant::now());
        let resp = execute_find_with_manual_clock(
            &req,
            &clock,
            &mut |stage, _| {
                if stage == QueryStage::Merge {
                    calls += 1;
                    if calls == 4 {
                        clock.set(clock.get() + Duration::from_millis(500));
                    }
                }
            },
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
        )
        .unwrap();
        assert!(resp.encoded_json.len() <= req.byte_budget);
        let page = resp.envelope;
        let rows = page["data"]["results"].as_array().unwrap();
        assert!(!rows.is_empty(), "empty page at {:?}", req.cursor);
        assert_eq!(page["partial"], page["next_cursor"].is_string());
        if cursors.is_empty() {
            // Three rows merged before expiry. Packing can flush only the
            // first. The cursor must replay the rest, including hop two.
            assert_eq!(calls, 4);
            assert_eq!(resp.total_matched, 3);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["path"], "a.rs");
            assert!(page["next_cursor"].is_string());
        }
        for item in rows {
            let path = expected
                .pop_first()
                .expect("unexpected extra impact result");
            assert_eq!(item["path"], path, "impact page skipped or repeated a row");
        }
        let Some(next) = page["next_cursor"].as_str() else {
            break;
        };
        assert!(cursors.insert(next.to_owned()), "stalled {next}");
        req.cursor = Some(next.to_owned());
    }
    assert!(expected.is_empty(), "{} missing", expected.len());
}

#[test]
fn reject_tampered_and_republished_same_commit() {
    let tmp = ScratchDir::new("stale");
    let paths = RepoIndexPaths::new(&tmp.path, "graph").unwrap();
    publish_graph(&paths, 20);
    let mut req = FindRequest::for_paths(FindSubcommand::Impact, "leaf", &paths);
    req.byte_budget = 700;
    let page = find(&req).unwrap().envelope;
    let cursor = page["next_cursor"].as_str().unwrap();
    req.cursor = Some(format!("{cursor}0"));
    assert_eq!(find(&req).unwrap_err().code, ErrorCode::InvalidInput);
    req.cursor = Some(cursor.to_owned());
    publish_graph(&paths, 21);
    assert_eq!(find(&req).unwrap_err().code, ErrorCode::InvalidInput);
}

#[test]
fn oversized_impact_frontier_requires_narrower_query() {
    let tmp = ScratchDir::new("oversize");
    let paths = RepoIndexPaths::new(&tmp.path, "graph").unwrap();
    publish_graph(&paths, 8200);
    let req = FindRequest::for_paths(FindSubcommand::Impact, "leaf", &paths);
    let err = find(&req).expect_err("must refuse oversized frontier");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("narrow the query"));
}

#[test]
fn every_command_pages_the_same_ordered_set_as_one_large_page() {
    use FindSubcommand::*;
    let tmp = ScratchDir::new("all-pages");
    let paths = RepoIndexPaths::new(&tmp.path, "graph").unwrap();
    publish_graph(&paths, 48);
    for (mode, query, count) in [
        // The 48 callers, root.rs, a.rs and last.rs all have their own
        // file row now. A one-byte literal considers every text file.
        (Files, "", 51),
        (Text, "x", 51),
        (Symbol, "中", 48),
        (Refs, "leaf", 48),
        (Callers, "leaf", 48),
        (Callees, "top", 48),
        (Impact, "leaf", 50),
        (Related, "中", 48),
        (Outline, "", 50),
    ] {
        let mut req = FindRequest::for_paths(mode, query, &paths);
        req.byte_budget = 64000;
        let full = find(&req).unwrap().envelope;
        assert!(full["next_cursor"].is_null());
        let expected = full["data"]["results"].as_array().unwrap();
        assert_eq!(expected.len(), count, "{mode:?}");
        if matches!(mode, Files | Text) {
            for path in ["root.rs", "a.rs", "last.rs"] {
                assert_eq!(expected.iter().filter(|r| r["path"] == path).count(), 1);
            }
        }
        req.byte_budget = 720;
        let mut seen = Vec::new();
        let mut cursors = BTreeSet::new();
        loop {
            let page = find(&req).unwrap().envelope;
            let items = page["data"]["results"].as_array().unwrap();
            assert!(!items.is_empty(), "{mode:?}");
            seen.extend_from_slice(items);
            let Some(next) = page["next_cursor"].as_str() else {
                break;
            };
            assert!(cursors.insert(next.to_owned()));
            req.cursor = Some(next.to_owned());
        }
        assert!(!cursors.is_empty());
        assert_eq!(&seen, expected, "{mode:?}");
    }
}

#[test]
fn reject_stale_walk_and_mid_file_edits() {
    let tmp = ScratchDir::new("stale-walk");
    let root = tmp.path.join("repo");
    let path = "中/a.txt";
    write_file(&root, path, "word\n".repeat(30).as_bytes());
    write_file(&root, "中/b.txt", b"word\n");
    let mut req = FindRequest::new(
        FindSubcommand::Text,
        "word",
        "stale",
        tmp.path.join("absent"),
    );
    req.byte_budget = 700;
    req.worktree_root = Some(root.clone());
    let page = find(&req).unwrap().envelope;
    req.cursor = Some(page["next_cursor"].as_str().unwrap().to_owned());
    let next = find(&req).unwrap().envelope;
    assert_eq!(
        next["data"]["results"][0]["line"],
        page["data"]["results"].as_array().unwrap().len() + 1
    );
    write_file(&root, path, b"word\n");
    assert_eq!(find(&req).unwrap_err().code, ErrorCode::InvalidInput);
    req.cursor = None;
    req.max_live_files = 1;
    let page = find(&req).unwrap().envelope;
    req.cursor = Some(page["next_cursor"].as_str().unwrap().to_owned());
    fs::rename(root.join(path), root.join("中/c.txt")).unwrap();
    // A rename can land in the same filesystem timestamp tick as the
    // original writes. Give the directory a distinct, fixed version.
    #[cfg(any(unix, windows))]
    {
        #[cfg(unix)]
        let dir = fs::File::open(root.join("中")).unwrap();
        #[cfg(windows)]
        let dir = {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
            fs::File::options()
                .write(true)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(root.join("中"))
                .unwrap()
        };
        dir.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000))
            .unwrap();
    }
    assert_eq!(find(&req).unwrap_err().code, ErrorCode::InvalidInput);
}

#[test]
fn changed_git_head_or_dirty_set_invalidates_live_pages() {
    let tmp = ScratchDir::new("stale-git");
    let root = tmp.path.join("repo");
    init_git_repo(&root);
    write_file(&root, "first.txt", b"one");
    let commit = commit_all(&root, "base");
    let paths = RepoIndexPaths::new(&tmp.path, "live").unwrap();
    GenerationPublisher::publish(&paths, &PublishSpec::base("live", &commit), |_| Ok(())).unwrap();
    let mut req = FindRequest::for_paths(FindSubcommand::Files, "", &paths);
    req.worktree_root = Some(root.clone());
    req.max_live_files = 1;
    write_file(&root, "a.txt", b"a");
    write_file(&root, "b.txt", b"b");
    let page = find(&req).unwrap().envelope;
    req.cursor = Some(page["next_cursor"].as_str().unwrap().to_owned());
    assert_eq!(
        find(&req).unwrap().envelope["data"]["results"][0]["path"],
        "b.txt"
    );
    write_file(&root, "c.txt", b"c");
    assert_eq!(find(&req).unwrap_err().code, ErrorCode::InvalidInput);
    fs::remove_file(root.join("c.txt")).unwrap();
    commit_all(&root, "advance");
    assert_eq!(find(&req).unwrap_err().code, ErrorCode::InvalidInput);
}
