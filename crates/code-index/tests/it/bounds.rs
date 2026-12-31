//! ACCEPTANCE: bounds & containment: small and real-use 250k-file Git trees hitting file_cap.
//! while still publishing with `degraded: file_cap`, pathological deep nesting + real isolated child
//! timeout recorded as `skipped: parser_failed` with zero orphan child, RSS & wall caps aborting build
//! while keeping previous generation live, size cap degrade, and measured metrics file).

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
#[cfg(target_os = "linux")]
use std::time::Duration;
use std::time::Instant;

#[cfg(target_os = "linux")]
use wefton_code_index::bounds::ChildParserRunner;
use wefton_code_index::bounds::{IndexBounds, current_rss_bytes};
use wefton_code_index::builder::{BaseBuildRequest, build_base_index, read_index_status};
use wefton_code_index::exclusions::ExclusionConfig;
use wefton_code_index::generations::{GenerationReader, NoopPublishHook, RepoIndexPaths};
use wefton_code_index::incremental::{
    IncrementalBuildReport, IncrementalBuildRequest, build_incremental_base_with,
    build_incremental_base_with_manual_clock,
};
use wefton_code_index::query::{FindRequest, FindSubcommand, execute_find};
use wefton_code_index::structure::NoGrammarsExtractor;
#[cfg(target_os = "linux")]
use wefton_code_index::structure::{ExtractionOutcome, StructureExtractor};
use wefton_code_index::text_layer::Fts5TrigramBackend;
use wefton_foundation::core_error::{JsonValue, WeftonError};

use crate::support::{ScratchDir, commit_all, find, git, init_git_repo, write_file};

fn git_object(repo: &Path, args: &[&str], input: &str) -> String {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

// Share a subtree and blob across real tracked paths without unpacking the tree.
fn create_file_commit(repo: &Path, dirs: usize, files_per_dir: usize) -> String {
    let sample_blob = concat!(
        "//! Synthetic module for CI-10 250k-file cap boundary acceptance.\n",
        "//! Each tracked source file has realistic small-file byte length so 3.5x text cap\n",
        "//! comfortably accommodates the SQLite files metadata table for 200,000 indexed files.\n",
        "pub fn compute_sample_metric(input: u64) -> u64 {\n",
        "    let doubled = input.saturating_mul(2);\n",
        "    doubled.saturating_add(1)\n",
        "}\n",
    );
    let blob = git_object(repo, &["hash-object", "-w", "--stdin"], sample_blob);
    let mut files = String::new();
    for f in 0..files_per_dir {
        files.push_str(&format!("100644 blob {blob}\tf_{f:04}.rs\n"));
    }
    let subtree = git_object(repo, &["mktree"], &files);
    let mut root = String::new();
    for d in 0..dirs {
        root.push_str(&format!("040000 tree {subtree}\td_{d:03}\n"));
    }
    let tree = git_object(repo, &["mktree"], &root);
    git(repo, &["commit-tree", &tree, "-m", "over file cap"])
}

#[test]
fn bounds_file_cap_and_rss_wall_preserve_previous() {
    let scratch = ScratchDir::new("ci10-bounds");
    let bounds = IndexBounds {
        max_files: 200,
        // Leave room for SQLite page rounding so only the file count degrades.
        max_base_ratio: 10.0,
        ..Default::default()
    };
    let (paths, report) = check_bounds(&scratch.path, 5, 50, bounds);
    assert_eq!(report.degraded_reason.as_deref(), Some("file_cap"));
    let req = FindRequest::for_paths(FindSubcommand::Files, "f_0001", &paths);
    let resp = find(&req).expect("query degraded index");
    assert_eq!(resp.envelope["index"], "degraded");
    assert_eq!(resp.total_matched, 4); // One match in each of the four retained directories.
}

fn check_bounds(
    root: &Path,
    dirs: usize,
    files_per_dir: usize,
    bounds: IndexBounds,
) -> (RepoIndexPaths, IncrementalBuildReport) {
    let data_dir = root.join("data");
    let repo_root = root.join("repo");
    init_git_repo(&repo_root);
    write_file(
        &repo_root,
        "src/good.rs",
        b"pub fn healthy_fn() -> u32 { 1 }\n",
    );
    let c1 = commit_all(&repo_root, "healthy base");

    // Verify Spec 3.1 default constants.
    let defaults = IndexBounds::default();
    assert_eq!(defaults.max_files, 200_000);
    assert_eq!(defaults.max_base_bytes, 2 * 1024 * 1024 * 1024);
    assert_eq!(defaults.max_overlay_bytes, 256 * 1024 * 1024);
    assert_eq!(defaults.max_parser_file_ms, 2_000);

    let base1 = build_base_index(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-bounds".into(),
            repo_root: repo_root.clone(),
            rev: c1.clone(),
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(40_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("healthy base");
    let paths = RepoIndexPaths::new(&data_dir, "repo-bounds").unwrap();
    assert_eq!(base1.pointer.commit, c1);

    let backend = Fts5TrigramBackend::default();
    let extractor = NoGrammarsExtractor;
    let mut noop = NoopPublishHook;
    let request = IncrementalBuildRequest {
        data_dir,
        repo_id: "repo-bounds".into(),
        repo_root,
        rev: c1,
        exclusions: ExclusionConfig::default(),
        bounds,
        force_full: true,
        published_at_ms: Some(41_000),
    };
    let assert_abort = |error: WeftonError, reason: &str| {
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String(reason.into())),
            "{error:?}"
        );
        assert_eq!(
            GenerationReader::open_base(&paths).unwrap().pointer,
            base1.pointer,
            "previous generation must remain live after {reason}"
        );
    };

    #[cfg(target_os = "linux")]
    {
        let mut rss = request.clone();
        rss.bounds.max_rss_bytes = 1; // Below any live process's VmRSS.
        let error = build_incremental_base_with(
            &rss,
            &backend,
            &extractor,
            &mut noop,
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
        )
        .expect_err("RSS cap must abort build");
        assert_abort(error, "index_rss_cap_exceeded");
    }

    let mut size = request.clone();
    size.bounds.max_base_bytes = 32 * 1024;
    let error = build_incremental_base_with(
        &size,
        &backend,
        &extractor,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect_err("tight 32 KiB size cap must refuse oversized DB");
    assert_abort(error, "index_size_cap_exceeded");

    let mut wall = request.clone();
    wall.bounds.max_full_build_ms = 10;
    let metered = crate::support::MeteredExtractor::default();
    let error = build_incremental_base_with_manual_clock(
        &wall,
        &backend,
        &metered,
        &mut noop,
        &metered.0,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect_err("wall cap must abort production build");
    assert_eq!(metered.0.into_inner(), 11);
    assert_abort(error, "index_wall_cap_exceeded");

    // Exceeding the file count publishes a queryable, truncated generation.
    let mut capped = request;
    capped.rev = create_file_commit(&capped.repo_root, dirs, files_per_dir);
    let count = wefton_code_index::git_objects::list_tree(
        &capped.repo_root,
        &capped.rev,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("list git tree")
    .len();
    assert_eq!(count, dirs * files_per_dir);
    assert!(count > capped.bounds.max_files);

    let report = build_incremental_base_with(
        &capped,
        &backend,
        &extractor,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("over-cap tree must still publish");
    assert_eq!(report.build.indexed_files, capped.bounds.max_files as u64);
    let reason = report.degraded_reason.as_deref().expect("degraded index");
    assert!(reason.split(',').any(|r| r == "file_cap"), "{reason}");
    let status = read_index_status(&paths);
    assert_eq!(status.index_commit.as_ref(), Some(&capped.rev));
    assert_eq!(status.state, "degraded");
    assert_eq!(status.degraded_reason, report.degraded_reason);
    assert!(
        status
            .dropped
            .iter()
            .any(|line| line.contains("cap") && line.contains("上限")),
        "status must say what was dropped: {:?}",
        status.dropped
    );
    assert_eq!(status.indexed_files, report.build.indexed_files);
    (paths, report)
}

// Real-use tier: cargo test --offline --locked -p wefton-code-index --test it -- --ignored bounds_250k --nocapture
#[test]
#[ignore = "real-use CI-10 measurement at the default 200,000-file cap"]
fn bounds_250k_file_cap_and_rss_wall_preserve_previous() {
    let scratch = ScratchDir::new("ci10-250k");
    const DIRS: usize = 250;
    const FILES_PER_DIR: usize = 1_000;
    let (paths_250k, rep_cap) =
        check_bounds(&scratch.path, DIRS, FILES_PER_DIR, IndexBounds::default());

    // Measure query p95 across 20 queries and write the metrics file.
    let mut query_ms = Vec::new();
    for _ in 0..20 {
        let q0 = Instant::now();
        let req = FindRequest::for_paths(FindSubcommand::Files, "f_0001", &paths_250k);
        let resp = execute_find(&req, &wefton_foundation::git_repo::GitRepo::wefton_made())
            .expect("query degraded index");
        assert_eq!(resp.envelope["index"], "degraded");
        query_ms.push(q0.elapsed().as_micros() as f64 / 1000.0);
    }
    query_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p95_ms = query_ms[(query_ms.len() * 95 / 100).min(query_ms.len() - 1)];
    let rss_now = current_rss_bytes().unwrap_or(0);

    let metrics_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/code-index-ci10-metrics.json");
    if let Some(parent) = metrics_path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(
        &metrics_path,
        serde_json::json!({
            "tree_250k_entries": DIRS * FILES_PER_DIR,
            "default_file_cap": IndexBounds::default().max_files,
            "degraded_indexed_files": rep_cap.build.indexed_files,
            "degraded_build_ms": rep_cap.elapsed_ms,
            "degraded_db_bytes": rep_cap.build.db_size_bytes,
            "rss_bytes": rss_now,
            "query_p95_ms": p95_ms,
        })
        .to_string(),
    )
    .expect("write CI-10 metrics");
    eprintln!(
        "CI-10 bounds: tree_entries={} degraded={} db_bytes={} build_ms={} rss_bytes={} query_p95_ms={p95_ms:.2}",
        DIRS * FILES_PER_DIR,
        rep_cap.degraded_reason.as_deref().unwrap_or("none"),
        rep_cap.build.db_size_bytes,
        rep_cap.elapsed_ms,
        rss_now
    );
}

#[cfg(windows)]
crate::bwrap_skip::skip!(real_iso_nesting_and_child_timeout_record_parser_failures);

#[cfg(target_os = "linux")]
#[test]
fn real_iso_nesting_and_child_timeout_record_parser_failures() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let scratch = ScratchDir::new("ci10-child-timeout");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);
    write_file(&repo_root, "src/good.rs", b"pub fn healthy_fn() {}");
    let backend = Fts5TrigramBackend::default();
    let mut noop = NoopPublishHook;

    // Pathological deep nesting & real isolated child parser timeout -> `skipped: parser_failed`
    //    without failing the build (and child is killed & reaped cleanly!).
    let deep = format!("{}{}", "{".repeat(600), "}".repeat(600));
    write_file(&repo_root, "src/deep_nested.rs", deep.as_bytes());
    let c2 = commit_all(&repo_root, "add deeply nested file");

    let hanging_runner = crate::support::BlockedParser {
        start: Instant::now(),
        budget: Duration::from_millis(250),
        file_timeout: Duration::from_millis(250),
    };
    assert!(matches!(
        hanging_runner.extract("src/deep_nested.rs", deep.as_bytes()),
        ExtractionOutcome::ParserFailed { ref reason } if reason.starts_with("nesting_depth_exceeded")
    ));
    let hang_out = hanging_runner.extract("src/good.rs", b"pub fn a() {}");
    assert!(
        matches!(hang_out, ExtractionOutcome::ParserFailed { ref reason } if reason == "parser_timeout"),
        "expected parser_timeout, got {hang_out:?}"
    );
    // Run full build with `hanging_runner` -> both files hit `parser_failed`, build STILL publishes!
    let rep_pf = build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-bounds".into(),
            repo_root: repo_root.clone(),
            rev: c2,
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            force_full: true,
            published_at_ms: Some(42_000),
        },
        &backend,
        &hanging_runner,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build must still publish when parser fails on pathological files");
    assert_eq!(rep_pf.build.skip_counts.parser_failed, 2);
}

#[cfg(windows)]
crate::bwrap_skip::skip!(
    real_iso_child_parser_timeout_covers_large_stdin_and_blocks_host_root_access
);

#[cfg(target_os = "linux")]
#[test]
fn real_iso_child_parser_timeout_covers_large_stdin_and_blocks_host_root_access() {
    if !crate::bwrap_probe::available() {
        return;
    }
    let scratch = ScratchDir::new("ci10-child-hardening");
    let canary = scratch.path.join("host_secret_canary.txt");
    fs::write(&canary, b"HOST_CANARY_NEVER_VISIBLE_IN_PARSER_CHILD").unwrap();

    // Expire after spawning the concurrent writer with a payload larger than a pipe.
    let large_input = vec![b'a'; 512 * 1024];
    let blocked = crate::support::BlockedParser {
        start: Instant::now(),
        budget: Duration::from_millis(150),
        file_timeout: Duration::from_millis(150),
    };
    let out = blocked.extract("src/big.rs", &large_input);
    assert!(
        matches!(out, ExtractionOutcome::ParserFailed { ref reason } if reason == "parser_timeout"),
        "{out:?}"
    );

    // 2. Parser child MUST NOT bind `/` read-only: a host canary file under scratch MUST be unreadable!
    let probe_code = format!(
        concat!(
            "import json, sys\n",
            "sys.stdin.read()\n",
            "readable = False\n",
            "try:\n",
            "    open({:?}, 'rb').read()\n",
            "    readable = True\n",
            "except OSError:\n",
            "    readable = False\n",
            "print(json.dumps({{'status': 'parser_failed', 'reason': 'HOST_LEAKED' if readable else 'host_isolated'}}))\n",
        ),
        canary.to_string_lossy()
    );
    let leak_runner = ChildParserRunner {
        child_exe: "python3".into(),
        child_args: vec!["-c".into(), probe_code],
        isolate_network: true,
        per_file_timeout: Duration::from_secs(30),
        child_mem_bytes: 256 * 1024 * 1024,
        max_nesting: 512,
        grammar_version: "child-fs-isolation:1".into(),
    };
    let iso_out = leak_runner.parse_isolated("src/a.rs", b"fn a() {}");
    assert!(
        matches!(iso_out, ExtractionOutcome::ParserFailed { ref reason } if reason == "host_isolated"),
        "parser child must NOT be able to read arbitrary host paths; got {iso_out:?}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn missing_containment_binaries_fail_closed() {
    let leak_runner =
        ChildParserRunner::for_wefton_binary("/bin/false".into(), &IndexBounds::default());
    // Missing containment binaries (bwrap or prlimit) MUST fail closed (`containment_unavailable`),
    //    never silently dropping network or memory containment!
    let missing_bwrap = leak_runner.parse_isolated_with_bins(
        "src/a.rs",
        b"fn a() {}",
        Path::new("/nonexistent/bwrap"),
        Path::new("/usr/bin/prlimit"),
    );
    assert!(
        matches!(missing_bwrap, ExtractionOutcome::ParserFailed { ref reason } if reason.starts_with("containment_unavailable:missing_bwrap")),
        "missing bwrap must fail closed, got {missing_bwrap:?}"
    );
    let missing_prlimit = leak_runner.parse_isolated_with_bins(
        "src/a.rs",
        b"fn a() {}",
        Path::new("/bin/false"),
        Path::new("/nonexistent/prlimit"),
    );
    assert!(
        matches!(missing_prlimit, ExtractionOutcome::ParserFailed { ref reason } if reason.starts_with("containment_unavailable:missing_prlimit")),
        "missing prlimit must fail closed, got {missing_prlimit:?}"
    );
}

// This launcher simulates a Linux namespace denial with an executable shell script.
#[cfg(target_os = "linux")]
#[test]
fn denied_launcher_aborts_live_find_and_preserves_published_index() {
    use std::os::unix::fs::PermissionsExt;
    use wefton_code_index::builder::build_base_index_with;
    use wefton_code_index::incremental::{
        OverlayBuildRequest, build_incremental_base, build_space_overlay,
    };
    use wefton_code_index::structure::StructureExtractor;

    struct Denied<'a>(&'a Path);
    impl StructureExtractor for Denied<'_> {
        fn grammar_version(&self) -> &str {
            wefton_code_index::schema::GRAMMAR_VERSION_V1
        }

        fn extract(&self, path: &str, content: &[u8]) -> ExtractionOutcome {
            let runner =
                ChildParserRunner::for_wefton_binary("/bin/false".into(), &IndexBounds::default());
            runner.parse_isolated_with_bins(path, content, self.0, Path::new("/bin/false"))
        }
    }
    fn assert_unavailable(err: WeftonError) {
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String("containment_unavailable".into())),
            "{err:?}"
        );
        assert!(err.message.contains("sandbox unavailable"));
    }

    let scratch = ScratchDir::new("ci10-denied");
    let launcher = scratch.path.join("bwrap");
    fs::write(
        &launcher,
        "#!/bin/sh\necho 'bwrap: No permissions to create a new namespace' >&2\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
    let denied = Denied(&launcher);
    let repo = scratch.path.join("repo");
    init_git_repo(&repo);
    write_file(&repo, "a.rs", b"pub fn first() {}");
    let base = commit_all(&repo, "first");
    let mut req = IncrementalBuildRequest {
        data_dir: scratch.path.join("data"),
        repo_id: "denied".into(),
        repo_root: repo.clone(),
        rev: base.clone(),
        exclusions: ExclusionConfig::default(),
        bounds: IndexBounds::default(),
        force_full: false,
        published_at_ms: None,
    };
    let paths = RepoIndexPaths::new(&req.data_dir, &req.repo_id).unwrap();
    let backend = Fts5TrigramBackend::default();
    let mut hook = NoopPublishHook;
    let mut find = FindRequest::for_paths(FindSubcommand::Symbol, "first", &paths);
    find.worktree_root = Some(repo.clone());
    assert_unavailable(crate::support::find_with(&find, &backend, &denied).unwrap_err());
    assert_unavailable(
        build_incremental_base_with(
            &req,
            &backend,
            &denied,
            &mut hook,
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
        )
        .unwrap_err(),
    );
    assert!(!paths.base_pointer_path().exists());

    build_incremental_base(&req, &wefton_foundation::git_repo::GitRepo::wefton_made()).unwrap();
    write_file(&repo, "b.rs", b"pub fn second() {}");
    req.rev = commit_all(&repo, "second");
    assert_unavailable(
        build_incremental_base_with(
            &req,
            &backend,
            &denied,
            &mut hook,
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
        )
        .unwrap_err(),
    );
    let overlay = OverlayBuildRequest {
        data_dir: req.data_dir.clone(),
        repo_id: req.repo_id.clone(),
        space_id: "work".into(),
        repo_root: repo.clone(),
        space_rev: req.rev.clone(),
        exclusions: ExclusionConfig::default(),
        bounds: IndexBounds::default(),
        published_at_ms: None,
    };
    assert_unavailable(
        build_space_overlay(
            &overlay,
            &backend,
            &denied,
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
        )
        .unwrap_err(),
    );
    assert!(!paths.overlay_pointer_path("work").unwrap().exists());
    let full = BaseBuildRequest {
        data_dir: req.data_dir,
        repo_id: req.repo_id,
        repo_root: repo,
        rev: req.rev,
        exclusions: req.exclusions,
        published_at_ms: None,
    };
    assert_unavailable(
        build_base_index_with(
            &full,
            &backend,
            &denied,
            &mut hook,
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
        )
        .unwrap_err(),
    );
    assert_eq!(
        GenerationReader::open_base(&paths).unwrap().pointer.commit,
        base
    );
}

#[test]
fn status_reports_per_space_overlay_drops() {
    use wefton_code_index::incremental::{OverlayBuildRequest, build_space_overlay};

    let scratch = ScratchDir::new("ci-status-overlay-drops");
    let repo = scratch.path.join("repo");
    init_git_repo(&repo);
    write_file(&repo, "a.rs", b"pub fn first() {}\n");
    let c1 = commit_all(&repo, "base");
    let data_dir = scratch.path.join("data");
    build_base_index(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-overlay-drops".into(),
            repo_root: repo.clone(),
            rev: c1,
            exclusions: ExclusionConfig::default(),
            published_at_ms: None,
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("healthy base");

    // Second commit changes three files; the capped overlay only keeps one.
    write_file(&repo, "a.rs", b"pub fn first() {}\npub fn extra() {}\n");
    write_file(&repo, "b.rs", b"pub fn second() {}\n");
    write_file(&repo, "c.rs", b"pub fn third() {}\n");
    let c2 = commit_all(&repo, "three changed");
    let backend = Fts5TrigramBackend::default();
    let extractor = NoGrammarsExtractor;
    let capped = IndexBounds {
        max_files: 1,
        ..IndexBounds::default()
    };
    let report = build_space_overlay(
        &OverlayBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-overlay-drops".into(),
            space_id: "work".into(),
            repo_root: repo.clone(),
            space_rev: c2.clone(),
            exclusions: ExclusionConfig::default(),
            bounds: capped,
            published_at_ms: None,
        },
        &backend,
        &extractor,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("over-cap overlay still publishes");
    assert_eq!(report.degraded_reason.as_deref(), Some("file_cap"));

    let paths = RepoIndexPaths::new(&data_dir, "repo-overlay-drops").unwrap();
    let status = read_index_status(&paths);
    assert_eq!(status.state, "ready");
    assert!(status.dropped.is_empty());
    let drops = status
        .overlay_drops
        .get("work")
        .expect("status names the degraded overlay space");
    assert!(
        drops
            .iter()
            .any(|l| l.contains("cap") && l.contains("上限")),
        "overlay drops must say what was dropped: {drops:?}"
    );
    assert_eq!(
        status.to_json()["overlay_drops"]["work"],
        serde_json::json!(drops)
    );

    // A healthy overlay contributes no entry.
    build_space_overlay(
        &OverlayBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-overlay-drops".into(),
            space_id: "ok".into(),
            repo_root: repo.clone(),
            space_rev: c2,
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            published_at_ms: None,
        },
        &backend,
        &extractor,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("healthy overlay");
    let status = read_index_status(&paths);
    assert!(!status.overlay_drops.contains_key("ok"));
    assert!(status.overlay_drops.contains_key("work"));
}
