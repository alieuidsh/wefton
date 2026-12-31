//! ACCEPTANCE: expanded red-list policy fingerprint forcing full rebuild.
//! without reuse, and bounded text, file and graph storage with measured empty-schema
//! DB overhead and no 256 KiB floor).

use wefton_code_index::bounds::IndexBounds;
use wefton_code_index::exclusions::ExclusionConfig;
use wefton_code_index::generations::{GenerationReader, NoopPublishHook, RepoIndexPaths};
use wefton_code_index::incremental::{IncrementalBuildRequest, build_incremental_base_with};
use wefton_code_index::schema::empty_schema_db_bytes;
use wefton_code_index::text_layer::Fts5TrigramBackend;

use crate::support::{ScratchDir, commit_all, init_git_repo, write_file};

#[test]
fn expanded_redlist_policy_change_forces_full_rebuild_and_removes_excluded_content() {
    let scratch = ScratchDir::new("ci07-redlist-fp");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);
    write_file(
        &repo_root,
        "src/ok.rs",
        b"pub fn ok_symbol() -> u32 { 1 }\n",
    );
    write_file(
        &repo_root,
        ".aws/custom",
        b"aws_secret_access_key = AWS_HOME_EXPANDED_TOKEN_99\n",
    );
    write_file(
        &repo_root,
        "secret_zone/data.rs",
        b"pub fn user_redlist_secret_42() -> u32 { 42 }\n",
    );
    let c1 = commit_all(&repo_root, "initial tracked files");

    let backend = Fts5TrigramBackend::default();
    let extractor = wefton_code_index::ts_extractor::TreeSitterExtractor::global();
    let mut noop = NoopPublishHook;
    let paths = RepoIndexPaths::new(&data_dir, "repo-redfp").unwrap();

    // 1. Initial build with unrelated home: all 3 files indexed.
    let r1 = build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-redfp".into(),
            repo_root: repo_root.clone(),
            rev: c1.clone(),
            exclusions: ExclusionConfig {
                data_dir: Some(data_dir.clone()),
                user_homes: vec!["/nonexistent-home-g15".into()],
                ..Default::default()
            },
            bounds: IndexBounds::default(),
            force_full: false,
            published_at_ms: Some(200_000),
        },
        &backend,
        extractor,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build 1");
    assert_eq!(r1.mode, "full");
    assert_eq!(r1.build.indexed_files, 3);

    // 2. Change ONLY `user_homes` to `repo_root` -> expanded `~/.aws` now excludes `.aws/custom`!
    //    Fingerprint of fully expanded policy MUST change -> NO reuse (full rebuild), `.aws/custom` gone!
    let r2 = build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-redfp".into(),
            repo_root: repo_root.clone(),
            rev: c1.clone(),
            exclusions: ExclusionConfig {
                data_dir: Some(data_dir.clone()),
                user_homes: vec![repo_root.to_string_lossy().into_owned()],
                ..Default::default()
            },
            bounds: IndexBounds::default(),
            force_full: false,
            published_at_ms: Some(201_000),
        },
        &backend,
        extractor,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build 2 with expanded home");
    assert_eq!(
        r2.mode, "full",
        "expanded home policy change must force full rebuild (no reuse)"
    );
    assert_eq!(r2.reused_blobs, 0);
    assert_eq!(r2.build.indexed_files, 2);
    assert!(r2.build.skip_counts.red_listed >= 1);
    let opened2 = GenerationReader::open_base(&paths).unwrap();
    let aws_rows: i64 = opened2
        .conn
        .query_row(
            "SELECT COUNT(*) FROM files WHERE path = '.aws/custom'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(aws_rows, 0, ".aws/custom must not remain in published DB");
    drop(opened2);

    // 3. Revert `user_homes` -> `.aws/custom` is re-included cleanly via full rebuild (not counted binary).
    let r3 = build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-redfp".into(),
            repo_root: repo_root.clone(),
            rev: c1.clone(),
            exclusions: ExclusionConfig {
                data_dir: Some(data_dir.clone()),
                user_homes: vec!["/nonexistent-home-g15".into()],
                ..Default::default()
            },
            bounds: IndexBounds::default(),
            force_full: false,
            published_at_ms: Some(202_000),
        },
        &backend,
        extractor,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build 3 revert home");
    assert_eq!(r3.mode, "full");
    assert_eq!(r3.build.indexed_files, 3);
    assert_eq!(r3.build.skip_counts.binary, 0);

    // 4. Add a user red-list entry to `<data>/red-list.txt` -> next incremental generation does NOT contain it!
    std::fs::write(data_dir.join("red-list.txt"), "**/secret_zone/**\n").unwrap();
    let r4 = build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-redfp".into(),
            repo_root: repo_root.clone(),
            rev: c1.clone(),
            exclusions: ExclusionConfig {
                data_dir: Some(data_dir.clone()),
                user_homes: vec!["/nonexistent-home-g15".into()],
                ..Default::default()
            },
            bounds: IndexBounds::default(),
            force_full: false,
            published_at_ms: Some(203_000),
        },
        &backend,
        extractor,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build 4 after adding user red-list entry");
    assert_eq!(r4.mode, "full");
    assert_eq!(r4.reused_blobs, 0);
    assert_eq!(r4.build.indexed_files, 2);
    assert!(r4.build.skip_counts.red_listed >= 1);

    let find_secret = crate::support::find_with(
        &wefton_code_index::query::FindRequest::for_paths(
            wefton_code_index::query::FindSubcommand::Symbol,
            "user_redlist_secret_42",
            &paths,
        ),
        &backend,
        extractor,
    )
    .unwrap();
    assert!(
        find_secret.envelope["data"]["results"]
            .as_array()
            .unwrap()
            .is_empty(),
        "user red-listed content must not appear in next generation"
    );
    let raw_db = std::fs::read(&r4.build.db_path).unwrap();
    assert!(
        !raw_db
            .windows(b"user_redlist_secret_42".len())
            .any(|w| w == b"user_redlist_secret_42"),
        "user red-listed token must not appear anywhere in published DB bytes"
    );
}

#[test]
fn ratio_size_cap_uses_measured_empty_schema_overhead_without_256k_floor() {
    let overhead = empty_schema_db_bytes().expect("measure empty schema overhead");
    eprintln!("CI-10 empty_schema_db_bytes={overhead}");
    assert!(overhead > 0, "empty schema DB must have non-zero size");

    // 1. Spec formula `min(3.5 x indexed_text, 2 GiB)` with NO 256 KiB floor!
    let defaults = IndexBounds::default();
    assert_eq!(
        defaults.effective_base_byte_cap(1_000),
        3_500,
        "effective_base_byte_cap must NOT enforce a 256 KiB floor"
    );
    assert_eq!(
        defaults.effective_base_byte_cap(1_000_000_000),
        2 * 1024 * 1024 * 1024,
        "effective_base_byte_cap must cap at 2 GiB"
    );

    // 2. Build a repo with 60 files; verify ratio cap without changing 2 GiB max_base_bytes!
    let scratch = ScratchDir::new("ci10-ratio-cap");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);
    for i in 0..60usize {
        write_file(
            &repo_root,
            &format!("src/mod_{i:02}.rs"),
            format!(
                "pub fn ratio_probe_fn_{i:02}(x: u64) -> u64 {{ x.wrapping_add({i}) }}\n\
                 pub struct RatioProbeStruct_{i:02} {{ pub field_{i:02}: u64 }}\n"
            )
            .as_bytes(),
        );
    }
    let c1 = commit_all(&repo_root, "60 files");

    let backend = Fts5TrigramBackend::default();
    let extractor = wefton_code_index::ts_extractor::TreeSitterExtractor::global();
    let mut noop = NoopPublishHook;
    let paths = RepoIndexPaths::new(&data_dir, "repo-ratio").unwrap();

    // Baseline under default 3.5x ratio publishes cleanly (or degrades to fit).
    let ok_rep = build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-ratio".into(),
            repo_root: repo_root.clone(),
            rev: c1.clone(),
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            force_full: true,
            published_at_ms: Some(300_000),
        },
        &backend,
        extractor,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("default 3.5x ratio build must succeed");
    assert_eq!(ok_rep.build.indexed_files, 60);
    let net_bytes = ok_rep.build.db_size_bytes.saturating_sub(overhead);
    let allowed = defaults.effective_base_byte_cap_for_graph(
        ok_rep.build.indexed_text_bytes,
        ok_rep.build.indexed_files,
        ok_rep.build.symbol_count,
        ok_rep.build.edge_count,
    );
    assert_eq!(
        allowed,
        defaults.effective_base_byte_cap_for_files(
            ok_rep.build.indexed_text_bytes,
            ok_rep.build.indexed_files
        ) + 128 * (ok_rep.build.symbol_count + ok_rep.build.edge_count)
    );
    eprintln!(
        "CI-10 ratio_check: text={} db={} overhead={} net={} cap={} degraded={:?}",
        ok_rep.build.indexed_text_bytes,
        ok_rep.build.db_size_bytes,
        overhead,
        net_bytes,
        allowed,
        ok_rep.degraded_reason
    );
    assert!(
        net_bytes <= allowed,
        "published net DB bytes ({net_bytes}) must be <= ratio cap ({allowed})"
    );

    // A tight ratio plus an absolute one-page payload cap must refuse publication,
    // and MUST preserve the previous live generation!
    let tight_ratio_bounds = IndexBounds {
        max_base_ratio: 0.001,
        max_base_bytes: overhead + 4_096,
        ..Default::default()
    };
    let ratio_err = build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-ratio".into(),
            repo_root: repo_root.clone(),
            rev: c1.clone(),
            exclusions: ExclusionConfig::default(),
            bounds: tight_ratio_bounds,
            force_full: true,
            published_at_ms: Some(301_000),
        },
        &backend,
        extractor,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect_err(
        "ratio cap above empty-schema overhead must refuse oversized DB without 256 KiB floor",
    );
    assert!(
        ratio_err.message.contains("cap") || ratio_err.message.contains("上限"),
        "unexpected ratio cap error: {}",
        ratio_err.message
    );
    let live = GenerationReader::open_base(&paths).unwrap();
    assert_eq!(live.pointer.published_at_ms, 300_000);

    // 3. Tiny-repo incremental build must reclaim freelist pages via VACUUM before degrading,
    // so adding one small file stays under the strict `empty_schema + 3.5x` cap with zero degradation.
    let tiny_repo = scratch.path.join("tiny-repo");
    init_git_repo(&tiny_repo);
    write_file(
        &tiny_repo,
        "src/lib.rs",
        b"pub fn triangular(n: u32) -> u64 { (n as u64) * ((n as u64) + 1) / 2 }\n",
    );
    let tc1 = commit_all(&tiny_repo, "tiny c1");
    let t1 = build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-tiny-inc".into(),
            repo_root: tiny_repo.clone(),
            rev: tc1,
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            force_full: false,
            published_at_ms: Some(302_000),
        },
        &backend,
        extractor,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("tiny repo initial build must succeed");
    assert_eq!(t1.mode, "full");
    write_file(
        &tiny_repo,
        "src/caller_probe.rs",
        b"pub fn probe_call(n: u32) -> u64 { crate::triangular(n) }\n",
    );
    let tc2 = commit_all(&tiny_repo, "tiny c2");
    let t2 = build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-tiny-inc".into(),
            repo_root: tiny_repo.clone(),
            rev: tc2,
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            force_full: false,
            published_at_ms: Some(303_000),
        },
        &backend,
        extractor,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("tiny repo incremental build must compact freelist and succeed without cap error");
    assert_eq!(t2.mode, "incremental");
    assert_eq!(t2.reused_blobs, 1);
    assert_eq!(t2.reparsed_blobs, 1);
    assert_eq!(t2.degraded_reason, None);
    assert!(
        t2.build.db_size_bytes.saturating_sub(overhead)
            <= defaults.effective_base_byte_cap_for_files(
                t2.build.indexed_text_bytes,
                t2.build.indexed_files
            )
    );
}

#[test]
fn live_find_query_deadline_enforced_mid_execution() {
    use std::time::{Duration, Instant};
    use wefton_code_index::query::{FindRequest, FindSubcommand};

    let scratch = ScratchDir::new("ci10-query-deadline");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);

    // Build a real index with 2,400 matching symbols across 40 files (60 defs/file),
    // each with realistic function body length so 2,400 symbols fit under default 3.5x ratio.
    for f in 0..40usize {
        let mut src = String::new();
        for k in 0..60usize {
            src.push_str(&format!(
                "/// Realistic function body {f}_{k} for CI-10 mid-query deadline enforcement.\n\
                 pub fn common_deadline_fn() -> usize {{\n\
                     let left_value = {f}.wrapping_mul(17).wrapping_add({k});\n\
                     let right_value = left_value.wrapping_add(31);\n\
                     left_value ^ right_value\n\
                 }}\n"
            ));
        }
        write_file(&repo_root, &format!("src/m_{f:02}.rs"), src.as_bytes());
    }
    let c1 = commit_all(&repo_root, "2400 symbols");

    let backend = Fts5TrigramBackend::default();
    let extractor = wefton_code_index::ts_extractor::TreeSitterExtractor::global();
    let mut noop = NoopPublishHook;
    let built = build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-dl".into(),
            repo_root: repo_root.clone(),
            rev: c1,
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            force_full: true,
            published_at_ms: Some(400_000),
        },
        &backend,
        extractor,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build index for deadline test");
    assert_eq!(built.build.symbol_count, 2400);

    let paths = RepoIndexPaths::new(&data_dir, "repo-dl").unwrap();

    // Charge work only after discovery. Interrupt the third merge, then
    // resume under a small byte cap before draining the remaining matches.
    let mut req = FindRequest::for_paths(FindSubcommand::Symbol, "common_deadline_fn", &paths);
    req.worktree_root = Some(repo_root);
    req.max_query_ms = Some(1);
    let clock = std::cell::Cell::new(Instant::now());
    let mut merges = 0;
    let mut page = wefton_code_index::query::execute_find_with_manual_clock(
        &req,
        &clock,
        &mut |stage, _| {
            if stage == wefton_code_index::query_cursor::QueryStage::Merge {
                merges += 1;
                clock.set(clock.get() + Duration::from_micros(400));
            }
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap();
    assert_eq!(merges, 3);
    assert_eq!(page.total_matched, 2);
    assert_eq!(
        page.envelope["data"]["results"].as_array().unwrap().len(),
        1
    );
    assert_eq!(page.envelope["partial"], true);
    let mut seen = 0;
    let mut pages = 0;
    loop {
        let rows = page.envelope["data"]["results"].as_array().unwrap();
        assert!(!rows.is_empty());
        assert!(page.encoded_json.len() <= req.byte_budget);
        for row in rows {
            assert_eq!(row["path"], format!("src/m_{:02}.rs", seen / 60));
            assert_eq!(row["line"], 2 + 6 * (seen % 60));
            seen += 1;
        }
        pages += 1;
        let Some(next) = page.envelope["next_cursor"].as_str() else {
            assert_eq!(page.envelope["partial"], false);
            break;
        };
        assert_eq!(page.envelope["partial"], true);
        assert_ne!(Some(next), req.cursor.as_deref());
        req.cursor = Some(next.to_owned());
        req.byte_budget = if pages <= 2 { 1024 } else { 64000 };
        page = crate::support::find(&req).unwrap();
    }
    assert!(pages > 3);
    assert_eq!(seen, 2400);
}

#[cfg(windows)]
crate::bwrap_skip::skip!(real_iso_live_find_hung_parser_respects_shared_deadline);

#[cfg(target_os = "linux")]
#[test]
fn real_iso_live_find_hung_parser_respects_shared_deadline() {
    use std::time::{Duration, Instant};
    use wefton_code_index::query::{FindRequest, FindSubcommand};

    if !crate::bwrap_probe::available() {
        return;
    }
    let scratch = ScratchDir::new("ci10-hung-live");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);
    let backend = Fts5TrigramBackend::default();
    write_file(
        &repo_root,
        "src/hung_untracked.rs",
        b"pub fn hung_live_marker() -> u32 { 9 }\n",
    );
    let clock = std::cell::Cell::new(Instant::now());
    let hanging_runner = crate::support::BlockedParser {
        start: clock.get(),
        budget: Duration::from_millis(250),
        file_timeout: Duration::from_secs(5),
    };
    let mut live_req = FindRequest::new(
        FindSubcommand::Symbol,
        "hung_live_marker",
        "repo-absent-hung",
        data_dir.join("index/repo-absent-hung"),
    );
    live_req.worktree_root = Some(repo_root.clone());
    live_req.max_live_ms = 250;
    live_req.max_query_live_ms = Some(250);
    let live_resp = wefton_code_index::query::execute_find_with_manual_clock_and_backend(
        &live_req,
        &backend,
        &hanging_runner,
        &clock,
        &mut |_, _| {},
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap();
    assert_eq!(live_resp.envelope["data"]["results"], serde_json::json!([]));
    assert_eq!(live_resp.envelope["partial"], true);
    let unscanned = live_resp.envelope["unscanned_paths"].as_array().unwrap();
    assert!(
        unscanned
            .iter()
            .any(|v| v.as_str() == Some("src/hung_untracked.rs")),
        "timed-out file must be reported in unscanned_paths: {}",
        live_resp.encoded_json
    );
    live_req.cursor = Some(
        live_resp.envelope["next_cursor"]
            .as_str()
            .unwrap()
            .to_owned(),
    );
    let resumed = crate::support::find(&live_req).unwrap().envelope;
    assert_eq!(resumed["partial"], false);
    assert!(resumed["next_cursor"].is_null());
    let hits = resumed["data"]["results"].as_array().unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["path"], "src/hung_untracked.rs");
}

#[test]
fn os_file_lock_excludes_concurrent_holders_and_never_deletes_live_temps() {
    use std::fs;
    use std::io::{BufRead, BufReader};
    use std::sync::Barrier;
    use std::thread;
    use wefton_code_index::generations::RepoLock;
    use wefton_foundation::core_error::ErrorCode;

    if let Ok(hold_dir) = std::env::var("WEFTON_CI02_LOCK_RACE_CHILD_DATA") {
        let paths = RepoIndexPaths::new(std::path::Path::new(&hold_dir), "repo-lock-race").unwrap();
        let _lock = RepoLock::acquire(&paths, "child_to_be_killed").unwrap();
        fs::write(paths.repo_dir.join(".tmp-orphan-child.db"), b"orphan").unwrap();
        println!("CHILD_LOCKED");
        crate::support::wait_for_parent();
        return;
    }

    let scratch = ScratchDir::new("ci02-lock-race");
    let data_dir = scratch.path.join("data");
    let paths = RepoIndexPaths::new(&data_dir, "repo-lock-race").unwrap();
    fs::create_dir_all(&paths.repo_dir).unwrap();

    let spawn_holder = || {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "policy_and_ratio_cap::os_file_lock_excludes_concurrent_holders_and_never_deletes_live_temps",
                "--exact",
                "--nocapture",
            ])
            .env("WEFTON_CI02_LOCK_RACE_CHILD_DATA", &data_dir)
            .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn lock child");
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).unwrap();
            assert!(n > 0, "child exited before CHILD_LOCKED");
            if line.contains("CHILD_LOCKED") {
                break;
            }
        }
        child
    };

    let mut live_child = spawn_holder();
    let holder = RepoLock::read_holder(&paths).unwrap().unwrap();
    assert_eq!(holder["pid"], live_child.id());
    assert_eq!(holder["purpose"], "child_to_be_killed");
    assert!(RepoLock::is_holder_stale(&paths).is_none());
    let conflict = RepoLock::acquire(&paths, "parent_contender")
        .expect_err("parent must see Conflict while child process holds lock");
    assert_eq!(conflict.code, ErrorCode::Conflict);
    live_child.kill().unwrap();
    live_child.wait().unwrap();
    assert_eq!(RepoLock::is_holder_stale(&paths), Some(holder));

    for round in 0..25usize {
        if round > 0 {
            let mut c = spawn_holder();
            c.kill().unwrap();
            let _ = c.wait();
        }
        // Return each guard to the parent. No contender can release its
        // lock until all six acquisition attempts have finished.
        let barrier = Barrier::new(6);
        let attempts = thread::scope(|scope| {
            let handles = (0..6)
                .map(|tid| {
                    let barrier = &barrier;
                    let paths = &paths;
                    scope.spawn(move || {
                        barrier.wait();
                        let lock = RepoLock::acquire(paths, &format!("contender-{round}-{tid}"))?;
                        let live_tmp = paths.repo_dir.join(format!(".tmp-live-{round}-{tid}.db"));
                        fs::write(&live_tmp, b"live-build-in-progress").unwrap();
                        Ok::<_, wefton_foundation::core_error::WeftonError>((lock, live_tmp))
                    })
                })
                .collect::<Vec<_>>();
            handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(
            attempts.iter().filter(|r| r.is_ok()).count(),
            1,
            "round {round}"
        );
        for error in attempts.iter().filter_map(|r| r.as_ref().err()) {
            assert_eq!(error.code, ErrorCode::Conflict);
        }
        let (_lock, live_tmp) = attempts.into_iter().flatten().next().unwrap();
        assert_eq!(
            RepoLock::acquire(&paths, "late contender")
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
        assert!(
            live_tmp.exists(),
            "round {round}: live temp deleted by contender"
        );
        fs::remove_file(live_tmp).unwrap();
        assert!(
            !paths.repo_dir.join(".tmp-orphan-child.db").exists(),
            "round {round}: orphaned temp file from killed child must be cleaned under exclusive lock"
        );
    }
}

#[test]
fn ratio_cap_many_tiny_files_and_long_paths() {
    for (count, long) in [(501, false), (3_000, true)] {
        let scratch = ScratchDir::new("ratio-cap-many-small");
        let repo = scratch.path.join("repo");
        let data = scratch.path.join("data");
        init_git_repo(&repo);
        for i in 0..count {
            let path = if long {
                format!(
                    "{}/{}/{}/file_{i:04}.txt",
                    "a".repeat(45),
                    "b".repeat(45),
                    "c".repeat(45)
                )
            } else {
                format!("src/file_{i:04}.txt")
            };
            write_file(&repo, &path, b"x\n");
        }
        let rev = commit_all(&repo, "tiny files");
        let request = IncrementalBuildRequest {
            data_dir: data,
            repo_id: "tiny".into(),
            repo_root: repo,
            rev,
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            force_full: false,
            published_at_ms: None,
        };
        let report = build_incremental_base_with(
            &request,
            &Fts5TrigramBackend::default(),
            &wefton_code_index::structure::NoGrammarsExtractor,
            &mut NoopPublishHook,
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
        )
        .unwrap();
        assert_eq!(report.build.indexed_files, count as u64);
    }
}

#[test]
fn ratio_cap_large_repeated_short_lines_still_degrades() {
    let scratch = ScratchDir::new("ratio-cap-lines");
    let repo = scratch.path.join("repo");
    init_git_repo(&repo);
    let lines = (0..20_000)
        .map(|i| format!("item{i:05}\n"))
        .collect::<String>();
    write_file(&repo, "lines.txt", lines.repeat(2).as_bytes());
    let rev = commit_all(&repo, "repeated lines");
    let request = IncrementalBuildRequest {
        data_dir: scratch.path.join("data"),
        repo_id: "lines".into(),
        repo_root: repo,
        rev,
        exclusions: ExclusionConfig::default(),
        bounds: IndexBounds {
            max_base_ratio: 0.001,
            ..Default::default()
        },
        force_full: false,
        published_at_ms: None,
    };
    let result = build_incremental_base_with(
        &request,
        &Fts5TrigramBackend::default(),
        &wefton_code_index::structure::NoGrammarsExtractor,
        &mut NoopPublishHook,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    );
    match result {
        Ok(report) => assert!(
            report
                .degraded_reason
                .as_deref()
                .is_some_and(|s| s.contains("size_cap"))
        ),
        Err(error) => assert!(error.message.contains("cap"), "{error:?}"),
    }
}

#[test]
fn dense_rust_graph_survives_full_and_incremental_builds_with_bounded_disk() {
    use wefton_code_index::query::{FindRequest, FindSubcommand};

    let scratch = ScratchDir::new("dense-rust");
    let repo = scratch.path.join("repo");
    init_git_repo(&repo);
    // Repeating a short call in a deep module used to charge the whole path
    // and object ID per site, then drop every definition, even on a full build.
    for i in 0..64 {
        let calls = format!("    helper_{i}();\n").repeat(64);
        write_file(
            &repo,
            &format!("crates/service_{i:03}/src/operations/maintenance/dispatch/input.rs"),
            format!("fn helper_{i}() {{}}\nfn process_{i}() {{\n{calls}}}\n").as_bytes(),
        );
    }
    let mut request = IncrementalBuildRequest {
        data_dir: scratch.path.join("data"),
        repo_id: "dense".into(),
        rev: commit_all(&repo, "dense graph"),
        repo_root: repo,
        exclusions: ExclusionConfig::default(),
        bounds: IndexBounds::default(),
        force_full: false,
        published_at_ms: None,
    };
    let paths = RepoIndexPaths::new(&request.data_dir, &request.repo_id).unwrap();
    let build = |req: &IncrementalBuildRequest| {
        build_incremental_base_with(
            req,
            &Fts5TrigramBackend::default(),
            wefton_code_index::ts_extractor::TreeSitterExtractor::global(),
            &mut NoopPublishHook,
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
        )
        .unwrap()
    };
    let full = build(&request);
    assert_eq!(full.build.symbol_count, 128);
    assert_eq!(full.build.edge_count, 4096);
    assert_eq!(full.degraded_reason, None);
    let bounds = &request.bounds;
    assert_eq!(
        bounds.effective_base_byte_cap_for_graph(0, 0, u64::MAX, u64::MAX),
        bounds.max_base_bytes
    );
    let cap =
        bounds.effective_base_byte_cap_for_graph(full.build.indexed_text_bytes, 64, 128, 4096);
    assert!(full.build.db_size_bytes <= empty_schema_db_bytes().unwrap() + cap);

    write_file(
        &request.repo_root,
        "src/added.rs",
        b"fn other() { helper_5(); }\n",
    );
    request.rev = commit_all(&request.repo_root, "additional caller");
    let updated = build(&request);
    assert_eq!(updated.mode, "incremental");
    assert_eq!(updated.reused_blobs, 64);
    assert_eq!(updated.build.edge_count, 4097);
    assert_eq!(updated.degraded_reason, None);
    let query = FindRequest::for_paths(FindSubcommand::Callers, "helper_5", &paths);
    let page = crate::support::find(&query).unwrap().envelope;
    let rows = page["data"]["results"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{page}");
    assert_eq!(rows[0]["call_line"], 3);
    assert_eq!(rows[1]["path"], "src/added.rs");

    // A real disk constraint still wins. Even the degraded answer spells
    // out the missing tier exactly once and leaves the file list usable.
    request.force_full = true;
    request.bounds.max_base_bytes = empty_schema_db_bytes().unwrap() + 64 * 1024;
    let limited = build(&request);
    assert!(limited.build.db_size_bytes <= request.bounds.max_base_bytes);
    assert_eq!(limited.degraded_reason.as_deref(), Some("size_cap"));
    let page = crate::support::find(&query).unwrap().envelope;
    assert_eq!(page["partial"], true);
    assert_eq!(
        page["notice"]
            .as_str()
            .unwrap()
            .matches("definitions and references")
            .count(),
        1
    );
    let files = FindRequest::for_paths(FindSubcommand::Files, "added.rs", &paths);
    assert_eq!(crate::support::find(&files).unwrap().total_matched, 1);
}
