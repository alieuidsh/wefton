//! ACCEPTANCE: (legacy `.lock/` directory migration,
//! unified query deadline across discovery/execution/merge, and resumable continuation cursors).

use std::cell::Cell;
use std::collections::BTreeSet;
use std::fs;
use std::time::{Duration, Instant};

use wefton_code_index::bounds::IndexBounds;
use wefton_code_index::exclusions::ExclusionConfig;
use wefton_code_index::generations::{NoopPublishHook, RepoIndexPaths};
use wefton_code_index::incremental::{IncrementalBuildRequest, build_incremental_base_with};
use wefton_code_index::query::{FindRequest, FindSubcommand, execute_find_with_manual_clock};
use wefton_code_index::query_cursor::{QueryContinuation, QueryStage, Source, SourceResumeKey};
use wefton_code_index::text_layer::Fts5TrigramBackend;
use wefton_code_index::ts_extractor::TreeSitterExtractor;

use crate::support::{ScratchDir, commit_all, init_git_repo, write_file};

#[cfg(target_os = "linux")]
fn linux_proc_starttime(pid: u32) -> Option<u64> {
    let raw = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rparen = raw.rfind(')')?;
    let after = raw.get(rparen + 2..)?;
    after.split_whitespace().nth(19)?.parse::<u64>().ok()
}

#[cfg(target_os = "linux")]
fn local_hostname() -> String {
    // Same-host fixtures must match the lock's own machine name: the kernel
    // name first, exactly like `lock_lease::local_hostname`.
    if let Some(host) = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
    {
        return host;
    }
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "localhost".into())
}

#[cfg(target_os = "linux")]
#[test]
fn legacy_lock_dir_dead_pid_proceeds_and_live_pid_returns_busy() {
    use std::process::{Command, Stdio};
    use wefton_code_index::builder::{BaseBuildRequest, build_base_index_with, read_index_status};
    use wefton_code_index::generations::{RepoLock, prune_generations};
    use wefton_foundation::core_error::ErrorCode;

    let scratch = ScratchDir::new("ci02-legacy-lock-dir");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);
    write_file(
        &repo_root,
        "src/lib.rs",
        b"pub fn legacy_lock_probe() -> u32 { 1 }\n",
    );
    let c1 = commit_all(&repo_root, "c1");

    let paths = RepoIndexPaths::new(&data_dir, "repo-legacy-lock").unwrap();
    let backend = Fts5TrigramBackend::default();
    let extractor = TreeSitterExtractor::global();
    let mut noop = NoopPublishHook;

    // Seed an initial generation first so prune has real state too.
    build_base_index_with(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-legacy-lock".into(),
            repo_root: repo_root.clone(),
            rev: c1.clone(),
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(10_000),
        },
        &backend,
        extractor,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("initial build");

    // 1. Replace `.lock` file with an old-format `.lock/` directory holding a DEAD pid.
    let _ = fs::remove_file(paths.lock_file());
    fs::create_dir_all(paths.lock_file()).unwrap();
    let dead_child = Command::new("/bin/true")
        .spawn()
        .expect("spawn short child");
    let dead_pid = dead_child.id();
    let mut dead_child = dead_child;
    let _ = dead_child.wait();
    fs::write(
        paths.lock_file().join("holder.json"),
        serde_json::json!({
            "pid": dead_pid,
            "host": local_hostname(),
            "acquired_at_ms": 1_000,
            "purpose": "pre_upgrade_build",
            "proc_starttime_ticks": 12345u64,
        })
        .to_string(),
    )
    .unwrap();
    fs::write(paths.repo_dir.join(".tmp-stale-legacy.db"), b"orphan").unwrap();

    // Status read-only inspection must report stale legacy holder without failing on EISDIR.
    let st = read_index_status(&paths);
    assert!(
        st.lock_holder.is_some(),
        "status must read legacy holder.json"
    );
    assert!(st.lock_stale, "dead legacy holder must be reported stale");

    // Build MUST migrate the dead legacy `.lock/` dir atomically and proceed.
    let built = build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-legacy-lock".into(),
            repo_root: repo_root.clone(),
            rev: c1.clone(),
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            force_full: true,
            published_at_ms: Some(20_000),
        },
        &backend,
        extractor,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build must recover dead legacy .lock/ dir and proceed");
    assert_eq!(built.build.indexed_files, 1);
    assert!(
        paths.lock_file().is_file(),
        ".lock must now be a regular lock file"
    );
    assert!(
        !paths.repo_dir.join(".tmp-stale-legacy.db").exists(),
        "orphaned temp file must be cleaned under exclusive lock"
    );

    // Also test dead legacy `.lock/` dir directly before `prune_generations`.
    let _ = fs::remove_file(paths.lock_file());
    fs::create_dir_all(paths.lock_file()).unwrap();
    fs::write(
        paths.lock_file().join("holder.json"),
        serde_json::json!({
            "pid": dead_pid,
            "host": local_hostname(),
            "acquired_at_ms": 1_500,
            "purpose": "pre_upgrade_prune",
            "proc_starttime_ticks": 12345u64,
        })
        .to_string(),
    )
    .unwrap();
    let prune_ok = prune_generations(&paths, 999_999, 0)
        .expect("prune must recover dead legacy .lock/ dir and proceed");
    assert!(!prune_ok.kept.is_empty());
    assert!(paths.lock_file().is_file());

    // Also test unreadable/corrupt `.lock/holder.json` -> recovered cleanly.
    let _ = fs::remove_file(paths.lock_file());
    fs::create_dir_all(paths.lock_file()).unwrap();
    fs::write(paths.lock_file().join("holder.json"), b"{corrupt").unwrap();
    let lock_after_corrupt =
        RepoLock::acquire(&paths, "recover_corrupt_legacy").expect("corrupt legacy dir recovers");
    drop(lock_after_corrupt);
    assert!(paths.lock_file().is_file());

    // 2. Replace `.lock` with an old-format `.lock/` directory holding a LIVE pid + matching start time.
    let mut live_child = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn live legacy holder");
    let live_pid = live_child.id();
    let live_start = linux_proc_starttime(live_pid).expect("live child starttime");

    let _ = fs::remove_file(paths.lock_file());
    fs::create_dir_all(paths.lock_file()).unwrap();
    fs::write(
        paths.lock_file().join("holder.json"),
        serde_json::json!({
            "pid": live_pid,
            "host": local_hostname(),
            "acquired_at_ms": 25_000,
            "purpose": "live_old_version_build",
            "proc_starttime_ticks": live_start,
        })
        .to_string(),
    )
    .unwrap();

    let live_st = read_index_status(&paths);
    assert!(live_st.lock_holder.is_some());
    assert!(!live_st.lock_stale, "live legacy holder must NOT be stale");

    // Both build and prune MUST return busy (`Conflict` / `index_repo_locked`) and leave `.lock/` intact.
    let build_busy = build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-legacy-lock".into(),
            repo_root: repo_root.clone(),
            rev: c1,
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            force_full: true,
            published_at_ms: Some(30_000),
        },
        &backend,
        extractor,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect_err("live legacy .lock/ dir must make build return busy");
    assert_eq!(build_busy.code, ErrorCode::Conflict);

    let prune_busy = prune_generations(&paths, 999_999, 0)
        .expect_err("live legacy .lock/ dir must make prune return busy");
    assert_eq!(prune_busy.code, ErrorCode::Conflict);
    assert!(
        paths.lock_file().is_dir() && paths.lock_file().join("holder.json").is_file(),
        "live legacy .lock/ directory must NOT be removed or renamed"
    );

    // Once the live legacy process exits, acquire proceeds cleanly!
    let _ = live_child.kill();
    let _ = live_child.wait();
    let recovered =
        RepoLock::acquire(&paths, "after_live_exit").expect("proceed after live legacy exits");
    drop(recovered);
    assert!(paths.lock_file().is_file());

    // 3. PID reuse protection: a LIVE pid whose `proc_starttime_ticks` does NOT match -> treated as dead!
    let mut reused_child = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn child for starttime mismatch");
    let reused_pid = reused_child.id();
    let reused_start = linux_proc_starttime(reused_pid).expect("reused child starttime");
    let _ = fs::remove_file(paths.lock_file());
    fs::create_dir_all(paths.lock_file()).unwrap();
    fs::write(
        paths.lock_file().join("holder.json"),
        serde_json::json!({
            "pid": reused_pid,
            "host": local_hostname(),
            "acquired_at_ms": 35_000,
            "purpose": "recycled_pid_build",
            "proc_starttime_ticks": reused_start.wrapping_add(9999),
        })
        .to_string(),
    )
    .unwrap();
    let migrated_reused = RepoLock::acquire(&paths, "after_pid_reuse")
        .expect("mismatched proc_starttime_ticks must be treated as dead and migrated");
    drop(migrated_reused);
    assert!(paths.lock_file().is_file());
    let _ = reused_child.kill();
    let _ = reused_child.wait();
}

#[test]
fn deadline_truncated_execution_emits_resumable_continuation_without_duplicates() {
    let scratch = ScratchDir::new("ci10-exec-resume");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);

    for f in 0..30usize {
        let mut src = String::new();
        for k in 0..20usize {
            src.push_str(&format!(
                "/// Realistic function body {f}_{k} for resumable deadline execution testing.\n\
                 pub fn resume_exec_target() -> usize {{\n\
                     let left_value = {f}.wrapping_mul(13).wrapping_add({k});\n\
                     let right_value = left_value.wrapping_add(31);\n\
                     let combined = left_value ^ right_value;\n\
                     combined.wrapping_add({f} + {k})\n\
                 }}\n"
            ));
        }
        write_file(&repo_root, &format!("src/f_{f:02}.rs"), src.as_bytes());
    }
    let c1 = commit_all(&repo_root, "600 symbols");

    let backend = Fts5TrigramBackend::default();
    let extractor = TreeSitterExtractor::global();
    let mut noop = NoopPublishHook;
    let built = build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-exec-resume".into(),
            repo_root: repo_root.clone(),
            rev: c1,
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            force_full: true,
            published_at_ms: Some(500_000),
        },
        &backend,
        extractor,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build index");
    assert_eq!(built.build.symbol_count, 600);
    let paths = RepoIndexPaths::new(&data_dir, "repo-exec-resume").unwrap();

    // Expire at the first SQL batch, after Git discovery, before collecting a row.
    let mut first_req =
        FindRequest::for_paths(FindSubcommand::Symbol, "resume_exec_target", &paths);
    first_req.worktree_root = Some(repo_root.clone());
    first_req.max_query_ms = Some(1);
    let clock = Cell::new(Instant::now());
    let mut executions = 0;
    let first_resp = execute_find_with_manual_clock(
        &first_req,
        &clock,
        &mut |stage, name| {
            if stage == QueryStage::Execution {
                assert_eq!(name, "base");
                executions += 1;
                clock.set(clock.get() + Duration::from_millis(1));
            }
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap();
    assert_eq!(executions, 1);
    // Never an empty list: the nearest matches are shown ahead of the ordered pages,
    // which the cursor starts from the beginning.
    assert!(first_resp.total_matched > 0);
    assert_ne!(
        first_resp.envelope["data"]["results"],
        serde_json::json!([])
    );
    let first_notice = first_resp.envelope["notice"].as_str().unwrap();
    assert!(first_notice.contains("cut after"), "{first_notice}");
    assert!(
        first_notice.contains("中只列出") && first_notice.contains("縮小範圍"),
        "cut text stays bilingual: {first_notice}"
    );
    let first_rows: Vec<(String, u64)> = first_resp.envelope["data"]["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["path"].as_str().unwrap().to_owned(),
                item["line"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(first_resp.envelope["partial"], true);
    let mut cursor = first_resp.envelope["next_cursor"]
        .as_str()
        .expect(
            "deadline-truncated query MUST emit non-null next_cursor even when 0 rows collected",
        )
        .to_owned();

    let mut seen: Vec<(String, u64)> = Vec::new();
    // Resume from `cursor` across pages until completion; must recover ALL 600 items with 0 duplicates!
    let mut pages = 1usize;
    loop {
        let mut req = FindRequest::for_paths(FindSubcommand::Symbol, "resume_exec_target", &paths);
        req.worktree_root = Some(repo_root.clone());
        req.byte_budget = 8_000;
        req.cursor = Some(cursor.clone());
        let resp = crate::support::find(&req).expect("resumed page ok");
        let rows = resp.envelope["data"]["results"].as_array().unwrap();
        assert!(!rows.is_empty());
        assert!(resp.encoded_json.len() <= req.byte_budget);
        for item in rows {
            seen.push((
                item["path"].as_str().unwrap().to_owned(),
                item["line"].as_u64().unwrap(),
            ));
        }
        pages += 1;
        match resp.envelope["next_cursor"].as_str() {
            Some(next) => {
                assert_ne!(next, cursor, "resumed cursor must make forward progress");
                cursor = next.to_owned();
            }
            None => {
                assert_eq!(resp.envelope["partial"], false);
                break;
            }
        }
        assert!(pages < 400, "pagination did not terminate");
    }
    let expected: Vec<_> = (0..30)
        .flat_map(|f| (0..20).map(move |k| (format!("src/f_{f:02}.rs"), 2 + 7 * k)))
        .collect();
    assert_eq!(
        seen, expected,
        "resume skipped, reordered or repeated a symbol"
    );
    for row in &first_rows {
        assert!(
            seen.contains(row),
            "first-page cut row {row:?} never appears on cursor pages"
        );
    }
}

#[test]
fn unicode_paths_resume_without_duplicates() {
    let key = SourceResumeKey {
        path: "資料/%:檔.rs".into(),
        tie: "函式:%".into(),
        ..Default::default()
    };
    for continuation in [
        Source::Base.after(key.clone()),
        Source::Overlay.after(key.clone()),
        Source::Live.after(key.clone()),
        Source::Live.after(SourceResumeKey {
            line: 3,
            skip: 1,
            ..key
        }),
    ] {
        assert_eq!(
            QueryContinuation::decode(Some(&continuation.encode("fp")), "fp").unwrap(),
            continuation
        );
    }
    let scratch = ScratchDir::new("unicode-cursor");
    let repo = scratch.path.join("repo");
    fs::create_dir_all(&repo).unwrap();
    for name in ["資料01.txt", "資料02.txt", "資料03.txt"] {
        write_file(&repo, name, b"content\n");
    }
    let mut req = FindRequest::new(
        FindSubcommand::Files,
        "",
        "unicode",
        scratch.path.join("absent"),
    );
    req.worktree_root = Some(repo);
    req.max_live_files = 1;
    let mut seen = Vec::new();
    for _ in 0..4 {
        let response = crate::support::find(&req).unwrap();
        for item in response.envelope["data"]["results"].as_array().unwrap() {
            seen.push(item["path"].as_str().unwrap().to_owned());
        }
        req.cursor = response.envelope["next_cursor"].as_str().map(str::to_owned);
        if req.cursor.is_none() {
            break;
        }
    }
    assert!(req.cursor.is_none(), "pagination must terminate");
    assert_eq!(seen, ["資料01.txt", "資料02.txt", "資料03.txt"]);
}

#[test]
fn large_absent_index_tree_is_bounded_and_resumes_all_files_without_duplicates() {
    let scratch = ScratchDir::new("ci10-absent-resume");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    fs::create_dir_all(&repo_root).unwrap();

    for dir_idx in 0..6usize {
        for file_idx in 0..45usize {
            write_file(
                &repo_root,
                &format!("pkg_{dir_idx:02}/mod_{file_idx:02}.rs"),
                format!("pub fn absent_fn_{dir_idx}_{file_idx}() -> u32 {{ 1 }}\n").as_bytes(),
            );
        }
    }
    let expected_total = 6 * 45;

    let mut seen: Vec<String> = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0usize;
    loop {
        let mut req = FindRequest::new(
            FindSubcommand::Files,
            "mod_",
            "repo-absent-big",
            data_dir.join("index/repo-absent-big"),
        );
        req.worktree_root = Some(repo_root.clone());
        req.max_live_files = 50;
        req.byte_budget = 64_000;
        req.cursor = cursor.clone();
        let resp = crate::support::find(&req).expect("absent page ok");
        let arr = resp.envelope["data"]["results"].as_array().unwrap();
        assert!(
            arr.len() <= 50,
            "each call must be bounded by max_live_files=50, got {}",
            arr.len()
        );
        for item in arr {
            seen.push(item["path"].as_str().unwrap().to_owned());
        }
        pages += 1;
        match resp.envelope["next_cursor"].as_str() {
            Some(next) => {
                assert_eq!(resp.envelope["partial"], true);
                cursor = Some(next.to_owned());
            }
            None => {
                assert_eq!(resp.envelope["partial"], false);
                break;
            }
        }
        assert!(pages < 30, "absent-index pagination did not terminate");
    }
    let unique: BTreeSet<_> = seen.iter().cloned().collect();
    assert!(
        pages >= 6,
        "270 files at 50/page must take >=6 pages, took {pages}"
    );
    assert_eq!(
        seen.len(),
        expected_total,
        "must recover all {expected_total} files"
    );
    assert_eq!(unique.len(), expected_total, "must have zero duplicates");
}

#[test]
fn hung_discovery_and_merge_each_stop_at_deadline_and_resume_cleanly() {
    use wefton_code_index::incremental::{OverlayBuildRequest, build_space_overlay};

    let scratch = ScratchDir::new("ci10-hung-all-stages");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);

    for i in 0..12usize {
        write_file(
            &repo_root,
            &format!("src/m_{i:02}.rs"),
            format!(
                "/// Base module {i:02} for hung-stage deadline and continuation test.\n\
                 pub fn merge_stage_target() -> usize {{ {i} + 100 }}\n"
            )
            .as_bytes(),
        );
    }
    let base_commit = commit_all(&repo_root, "base 12 files");

    let backend = Fts5TrigramBackend::default();
    let extractor = TreeSitterExtractor::global();
    let mut noop = NoopPublishHook;
    build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-stages".into(),
            repo_root: repo_root.clone(),
            rev: base_commit.clone(),
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            force_full: true,
            published_at_ms: Some(600_000),
        },
        &backend,
        extractor,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build base");

    // Create space overlay: shadow `m_03.rs`, tombstone `m_04.rs`, add `m_ov.rs`.
    crate::support::git(&repo_root, &["checkout", "-b", "sp-merge"]);
    write_file(
        &repo_root,
        "src/m_03.rs",
        b"/// Overlay shadowed version.\npub fn merge_stage_target() -> usize { 303 }\n",
    );
    fs::remove_file(repo_root.join("src/m_04.rs")).unwrap();
    write_file(
        &repo_root,
        "src/m_ov.rs",
        b"/// Overlay-only file.\npub fn merge_stage_target() -> usize { 999 }\n",
    );
    let space_commit = commit_all(&repo_root, "overlay shadow + tombstone + add");

    build_space_overlay(
        &OverlayBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-stages".into(),
            space_id: "sp-merge".into(),
            repo_root: repo_root.clone(),
            space_rev: space_commit,
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            published_at_ms: Some(601_000),
        },
        &backend,
        extractor,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build overlay");

    // Also make an uncommitted live edit on `src/m_07.rs`.
    write_file(
        &repo_root,
        "src/m_07.rs",
        b"/// Live dirty edit.\npub fn merge_stage_target() -> usize { 707 }\n",
    );

    let paths = RepoIndexPaths::new(&data_dir, "repo-stages").unwrap();
    let expected_pairs: Vec<(String, String)> = [
        ("src/m_00.rs", "base"),
        ("src/m_01.rs", "base"),
        ("src/m_02.rs", "base"),
        ("src/m_05.rs", "base"),
        ("src/m_06.rs", "base"),
        ("src/m_08.rs", "base"),
        ("src/m_09.rs", "base"),
        ("src/m_10.rs", "base"),
        ("src/m_11.rs", "base"),
        ("src/m_03.rs", "overlay"),
        ("src/m_ov.rs", "overlay"),
        ("src/m_07.rs", "live"),
    ]
    .into_iter()
    .map(|(p, s)| (p.to_owned(), s.to_owned()))
    .collect();

    let drain_from_cursor = |initial_items: Vec<(String, String)>, start_cursor: String| {
        let mut all = initial_items;
        let mut cur = Some(start_cursor);
        let mut hops = 0usize;
        while let Some(c) = cur {
            let mut req =
                FindRequest::for_paths(FindSubcommand::Symbol, "merge_stage_target", &paths);
            req.space_id = Some("sp-merge".into());
            req.worktree_root = Some(repo_root.clone());
            req.cursor = Some(c.clone());
            let resp = crate::support::find(&req).expect("resume ok");
            let rows = resp.envelope["data"]["results"].as_array().unwrap();
            assert!(!rows.is_empty());
            for it in rows {
                all.push((
                    it["path"].as_str().unwrap().to_owned(),
                    it["source"].as_str().unwrap().to_owned(),
                ));
            }
            cur = resp.envelope["next_cursor"].as_str().map(str::to_owned);
            assert_ne!(cur.as_deref(), Some(c.as_str()));
            assert_eq!(resp.envelope["partial"], cur.is_some());
            hops += 1;
            assert!(hops < 50, "resume loop did not terminate");
        }
        assert_eq!(
            all, expected_pairs,
            "resume skipped, reordered or repeated a result"
        );
    };

    // Exhaust the budget on the first discovery step, before Git or SQL.
    let mut disc_req = FindRequest::for_paths(FindSubcommand::Symbol, "merge_stage_target", &paths);
    disc_req.space_id = Some("sp-merge".into());
    disc_req.worktree_root = Some(repo_root.clone());
    disc_req.max_query_ms = Some(120);
    let clock = Cell::new(Instant::now());
    let mut stages = Vec::new();
    let disc_resp = execute_find_with_manual_clock(
        &disc_req,
        &clock,
        &mut |stage, name| {
            stages.push((stage, name.to_owned()));
            clock.set(clock.get() + Duration::from_millis(120));
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap();
    assert_eq!(stages, [(QueryStage::Discovery, "head".to_owned())]);
    assert_ne!(disc_resp.envelope["data"]["results"], serde_json::json!([]));
    assert_eq!(
        disc_resp.envelope["unscanned_paths"],
        serde_json::json!(["."])
    );
    assert_eq!(disc_resp.envelope["partial"], true);
    let disc_notice = disc_resp.envelope["notice"].as_str().unwrap();
    assert!(disc_notice.contains("cut after"), "{disc_notice}");
    assert!(
        disc_notice.contains("中只列出") && disc_notice.contains("縮小範圍"),
        "cut text stays bilingual: {disc_notice}"
    );
    let disc_first: Vec<(String, String)> = disc_resp.envelope["data"]["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["path"].as_str().unwrap().to_owned(),
                item["source"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    let disc_cur = disc_resp.envelope["next_cursor"]
        .as_str()
        .expect("hung discovery must emit working continuation cursor")
        .to_owned();
    drain_from_cursor(Vec::new(), disc_cur);
    // The hung-discovery cut shows base rows only: overlay shadows, tombstones
    // and live dirt apply on cursor pages, so those three base rows never recur.
    for row in &disc_first {
        assert!(
            expected_pairs.contains(row)
                || (row.1 == "base"
                    && ["src/m_03.rs", "src/m_04.rs", "src/m_07.rs"].contains(&row.0.as_str())),
            "discovery cut row {row:?} is neither paged nor base-superseded"
        );
    }

    // Charge 50 ms per merge. At equality the third item is interrupted,
    // and packing may flush only the first of the two already merged rows.
    let mut merge_req = disc_req;
    merge_req.max_query_ms = Some(150);
    let clock = Cell::new(Instant::now());
    let mut merges = Vec::new();
    let merge_p1 = execute_find_with_manual_clock(
        &merge_req,
        &clock,
        &mut |stage, path| {
            if stage == QueryStage::Merge {
                merges.push(path.to_owned());
                clock.set(clock.get() + Duration::from_millis(50));
            }
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap();
    assert_eq!(merges, ["src/m_00.rs", "src/m_01.rs", "src/m_02.rs"]);
    assert_eq!(merge_p1.total_matched, 2);
    assert_eq!(merge_p1.envelope["partial"], true);
    let merge_p1_items: Vec<(String, String)> = merge_p1.envelope["data"]["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| {
            (
                it["path"].as_str().unwrap().to_owned(),
                it["source"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(merge_p1_items, expected_pairs[..1]);
    let merge_cur = merge_p1.envelope["next_cursor"]
        .as_str()
        .expect("hung merge must emit working continuation cursor")
        .to_owned();
    drain_from_cursor(merge_p1_items, merge_cur);
}

#[cfg(windows)]
crate::bwrap_skip::skip!(real_iso_hung_parser_resumes_at_second_file_without_duplicates);

#[cfg(target_os = "linux")]
#[test]
fn real_iso_hung_parser_resumes_at_second_file_without_duplicates() {
    use wefton_code_index::query::execute_find_with_manual_clock_and_backend;
    use wefton_code_index::structure::{ExtractionOutcome, StructureExtractor};

    if !crate::bwrap_probe::available() {
        return;
    }
    let scratch = ScratchDir::new("ci10-hung-exec");
    let data_dir = scratch.path.join("data");
    let backend = Fts5TrigramBackend::default();
    struct HangSecondFileExtractor {
        inner: &'static TreeSitterExtractor,
        hung: crate::support::BlockedParser,
    }
    impl StructureExtractor for HangSecondFileExtractor {
        fn grammar_version(&self) -> &str {
            self.inner.grammar_version()
        }
        fn extract(&self, path: &str, content: &[u8]) -> ExtractionOutcome {
            self.inner.extract(path, content)
        }
        fn extract_with_deadline(
            &self,
            path: &str,
            content: &[u8],
            deadline: Option<Instant>,
        ) -> ExtractionOutcome {
            if path.ends_with("b_hung.rs") {
                self.hung.extract_with_deadline(path, content, deadline)
            } else {
                self.inner.extract_with_deadline(path, content, deadline)
            }
        }
    }

    let live_dir = scratch.path.join("live-exec-hung");
    for (i, name) in ["a_first", "b_hung", "c_third"].iter().enumerate() {
        write_file(
            &live_dir,
            &format!("src/{name}.rs"),
            format!("pub fn exec_live_sym() -> u32 {{ {} }}\n", i + 1).as_bytes(),
        );
    }

    let clock = Cell::new(Instant::now());
    let hang_ext = HangSecondFileExtractor {
        inner: TreeSitterExtractor::global(),
        hung: crate::support::BlockedParser {
            start: clock.get(),
            budget: Duration::from_millis(250),
            file_timeout: Duration::from_secs(5),
        },
    };
    let mut exec_req = FindRequest::new(
        FindSubcommand::Symbol,
        "exec_live_sym",
        "repo-exec-live",
        data_dir.join("index/repo-exec-live"),
    );
    exec_req.worktree_root = Some(live_dir.clone());
    exec_req.max_live_ms = 250;
    exec_req.max_query_live_ms = Some(250);
    let exec_p1 = execute_find_with_manual_clock_and_backend(
        &exec_req,
        &backend,
        &hang_ext,
        &clock,
        &mut |_, _| {},
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap();
    assert_eq!(
        exec_p1.envelope["unscanned_paths"],
        serde_json::json!(["src/b_hung.rs"])
    );
    assert_eq!(exec_p1.envelope["partial"], true);
    let p1_paths: Vec<String> = exec_p1.envelope["data"]["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["path"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(p1_paths, vec!["src/a_first.rs"]);
    let exec_cur = exec_p1.envelope["next_cursor"]
        .as_str()
        .expect("hung execution must emit continuation cursor")
        .to_owned();

    // Resume with healthy extractor: MUST skip `src/a_first.rs` and recover `b_hung.rs` + `c_third.rs`!
    let mut exec_req2 = exec_req.clone();
    exec_req2.cursor = Some(exec_cur);
    let exec_p2 = crate::support::find(&exec_req2).expect("resume exec ok");
    assert_eq!(exec_p2.envelope["partial"], false);
    assert!(exec_p2.envelope["next_cursor"].is_null());
    let p2_paths: Vec<String> = exec_p2.envelope["data"]["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["path"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(p2_paths, vec!["src/b_hung.rs", "src/c_third.rs"]);
}
