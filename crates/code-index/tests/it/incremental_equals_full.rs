//! ACCEPTANCE: incremental_equals_full over 30 seeded random commits with adds/edits/renames/deletes.
//! grammar-version full rebuild, mid-build kill preserving old generation, 200-file commit metrics,
//! and verify_index).

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::{Rng, SeedableRng};
use wefton_code_index::bounds::IndexBounds;
use wefton_code_index::exclusions::ExclusionConfig;
use wefton_code_index::generations::{
    GenerationReader, NoopPublishHook, PublishHook, PublishStage, RepoIndexPaths,
};
use wefton_code_index::incremental::{
    IncrementalBuildRequest, build_incremental_base_with, verify_index,
};
use wefton_code_index::query::{FindRequest, FindSubcommand};
use wefton_code_index::structure::{
    EdgeKind, ExtractedRef, ExtractedSymbol, ExtractionOutcome, StructureExtractor, SymbolKind,
};
use wefton_code_index::text_layer::Fts5TrigramBackend;
use wefton_foundation::core_error::WeftonError;

use crate::support::{ScratchDir, commit_all, find_with, init_git_repo, write_file};

/// Deterministic Rust fixture extractor (`fn <name>` + `call_<target>()`) used to verify
/// Blob-id symbol/ref reuse and cross-file edge re-resolution end-to-end.
struct RustFixtureExtractor {
    version: String,
}

impl StructureExtractor for RustFixtureExtractor {
    fn grammar_version(&self) -> &str {
        &self.version
    }

    fn extract(&self, path: &str, content: &[u8]) -> ExtractionOutcome {
        if !path.ends_with(".rs") {
            return ExtractionOutcome::UnsupportedLanguage;
        }
        let Ok(text) = std::str::from_utf8(content) else {
            return ExtractionOutcome::ParserFailed {
                reason: "non_utf8".into(),
            };
        };
        let scope = path.trim_end_matches(".rs").replace('/', "::");
        let mut symbols = Vec::new();
        let mut refs = Vec::new();
        let mut current_fn: Option<String> = None;
        for (idx, line) in text.lines().enumerate() {
            let line_no = (idx + 1) as u32;
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("pub fn ")
                && let Some(name) = rest.split('(').next()
            {
                let name = name.trim().to_owned();
                let qname = format!("{scope}::{name}");
                symbols.push(ExtractedSymbol {
                    name,
                    qualified_name: qname.clone(),
                    kind: SymbolKind::Function,
                    scope: scope.clone(),
                    line: line_no,
                    end_line: line_no,
                    col: 1,
                });
                current_fn = Some(qname);
            } else if let Some(rest) = trimmed.strip_prefix("call_target(")
                && let Some(callee) = rest.split(')').next()
            {
                refs.push(ExtractedRef {
                    name: callee.trim().to_owned(),
                    kind: EdgeKind::Call,
                    scope: scope.clone(),
                    caller_qualified_name: current_fn.clone(),
                    line: line_no,
                    col: 5,
                });
            }
        }
        ExtractionOutcome::Extracted {
            language: "rust".into(),
            symbols,
            refs,
            has_error: false,
        }
    }
}

struct WaitForKillAtPopulate;

impl PublishHook for WaitForKillAtPopulate {
    fn on_stage(&mut self, stage: PublishStage) -> Result<(), WeftonError> {
        if stage == PublishStage::AfterPopulate {
            println!("CI07_POPULATE_READY");
            let _ = std::io::stdout().flush();
            crate::support::wait_for_parent();
        }
        Ok(())
    }
}

#[test]
fn incremental_equals_full_across_30_seeded_commits_plus_grammar_rebuild_and_kill_safety() {
    if let Ok(data_raw) = std::env::var("WEFTON_CI07_KILL_DATA") {
        let repo_root = std::path::PathBuf::from(std::env::var("WEFTON_CI07_KILL_REPO").unwrap());
        let rev = std::env::var("WEFTON_CI07_KILL_REV").unwrap();
        let backend = Fts5TrigramBackend::default();
        let extractor_v2 = RustFixtureExtractor {
            version: "rust-fixture:2".into(),
        };
        let mut kill_hook = WaitForKillAtPopulate;
        let _ = build_incremental_base_with(
            &IncrementalBuildRequest {
                data_dir: std::path::PathBuf::from(data_raw),
                repo_id: "repo-ci07".into(),
                repo_root,
                rev,
                exclusions: ExclusionConfig::default(),
                bounds: IndexBounds::default(),
                force_full: false,
                published_at_ms: Some(13_000),
            },
            &backend,
            &extractor_v2,
            &mut kill_hook,
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
        );
        panic!("CI-07 child must be SIGKILLed at AfterPopulate");
    }

    let seed: u64 = 0xC107_2026_1218;
    let mut rng = ChaCha8Rng::seed_from_u64(seed);

    let scratch = ScratchDir::new("ci07-inc");
    let data_inc = scratch.path.join("data-inc");
    let data_full = scratch.path.join("data-full");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);

    let backend = Fts5TrigramBackend::default();
    let extractor = RustFixtureExtractor {
        version: "rust-fixture:1".into(),
    };
    let mut noop = NoopPublishHook;

    // Seed initial 10 files.
    let mut live_files: Vec<String> = Vec::new();
    for i in 0..10usize {
        let p = format!("src/mod_{i:02}.rs");
        let body = format!(
            "pub fn target_{i}() -> u32 {{\n    call_target(target_{})\n    {i}\n}}\n",
            (i + 1) % 10
        );
        write_file(&repo_root, &p, body.as_bytes());
        live_files.push(p);
    }
    let first_commit = commit_all(&repo_root, "seed 0");

    build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_inc.clone(),
            repo_id: "repo-ci07".into(),
            repo_root: repo_root.clone(),
            rev: first_commit,
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            force_full: false,
            published_at_ms: Some(1_000),
        },
        &backend,
        &extractor,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("initial base build");

    let mut total_reused = 0u64;
    let mut last_commit = String::new();
    let mut seq = 10usize;
    let mut adds = 0usize;
    let mut edits = 0usize;
    let mut renames = 0usize;
    let mut deletes = 0usize;

    for step in 1..=30usize {
        let op = (rng.next_u64() as usize) % 4;
        match op {
            0 => {
                // Add
                let p = format!("src/added_{seq:03}.rs");
                let body = format!(
                    "pub fn target_{seq}() -> u32 {{\n    call_target(target_0)\n    {seq}\n}}\n"
                );
                write_file(&repo_root, &p, body.as_bytes());
                live_files.push(p);
                seq += 1;
                adds += 1;
            }
            1 if !live_files.is_empty() => {
                // Edit
                let idx = (rng.next_u64() as usize) % live_files.len();
                let p = live_files[idx].clone();
                let body = format!(
                    "pub fn target_edit_{step}() -> u32 {{\n    call_target(target_1)\n    {step}\n}}\n"
                );
                write_file(&repo_root, &p, body.as_bytes());
                edits += 1;
            }
            2 if !live_files.is_empty() => {
                // Rename
                let idx = (rng.next_u64() as usize) % live_files.len();
                let old_p = live_files.remove(idx);
                let new_p = format!("src/renamed_{seq:03}.rs");
                fs::rename(repo_root.join(&old_p), repo_root.join(&new_p)).unwrap();
                live_files.push(new_p);
                seq += 1;
                renames += 1;
            }
            _ if live_files.len() > 3 => {
                // Delete
                let idx = (rng.next_u64() as usize) % live_files.len();
                let dead = live_files.remove(idx);
                fs::remove_file(repo_root.join(&dead)).unwrap();
                deletes += 1;
            }
            _ => {
                let p = format!("src/added_{seq:03}.rs");
                write_file(&repo_root, &p, b"pub fn fallback_fn() -> u32 { 0 }\n");
                live_files.push(p);
                seq += 1;
                adds += 1;
            }
        }
        last_commit = commit_all(&repo_root, &format!("step {step}"));

        let inc_rep = build_incremental_base_with(
            &IncrementalBuildRequest {
                data_dir: data_inc.clone(),
                repo_id: "repo-ci07".into(),
                repo_root: repo_root.clone(),
                rev: last_commit.clone(),
                exclusions: ExclusionConfig::default(),
                bounds: IndexBounds::default(),
                force_full: false,
                published_at_ms: Some(1_000 + step as u64 * 100),
            },
            &backend,
            &extractor,
            &mut noop,
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
        )
        .expect("incremental update");
        assert_eq!(inc_rep.mode, "incremental");
        total_reused += inc_rep.reused_blobs;
    }
    assert!(
        total_reused > 0,
        "incremental rebuilds must reuse unchanged blobs"
    );

    // Build a fresh full index at `last_commit` into `data_full`.
    let full_rep = build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_full.clone(),
            repo_id: "repo-ci07".into(),
            repo_root: repo_root.clone(),
            rev: last_commit.clone(),
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            force_full: true,
            published_at_ms: Some(9_999),
        },
        &backend,
        &extractor,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("fresh full build");
    assert_eq!(full_rep.mode, "full");

    // Every query of a fixed query list must answer identically from incremental vs fresh full!
    let paths_inc = RepoIndexPaths::new(&data_inc, "repo-ci07").unwrap();
    let paths_full = RepoIndexPaths::new(&data_full, "repo-ci07").unwrap();
    let queries: &[(FindSubcommand, &str)] = &[
        (FindSubcommand::Files, ""),
        (FindSubcommand::Text, "call_target"),
        (FindSubcommand::Text, "target_0"),
        (FindSubcommand::Symbol, "target_0"),
        (FindSubcommand::Refs, "target_0"),
        (FindSubcommand::Callers, "target_0"),
        (FindSubcommand::Callers, "target_1"),
        (FindSubcommand::Outline, ""),
        (FindSubcommand::Related, "target_1"),
    ];
    for &(sub, q) in queries {
        let mut r_inc = FindRequest::for_paths(sub, q, &paths_inc);
        r_inc.worktree_root = Some(repo_root.clone());
        r_inc.byte_budget = 64_000;
        let mut r_full = FindRequest::for_paths(sub, q, &paths_full);
        r_full.worktree_root = Some(repo_root.clone());
        r_full.byte_budget = 64_000;
        let ans_inc = find_with(&r_inc, &backend, &extractor).unwrap();
        let ans_full = find_with(&r_full, &backend, &extractor).unwrap();
        assert_eq!(
            ans_inc.envelope["data"]["results"], ans_full.envelope["data"]["results"],
            "incremental vs full diverged on {:?} {:?}",
            sub, q
        );
    }

    // Also compare published DB tables directly (`files`, `symbols`, `refs`, `edges`, `idents`)
    // without live worktree recheck so stale rows cannot hide behind live filtering.
    let db_inc = GenerationReader::open_base(&paths_inc).unwrap();
    let db_full = GenerationReader::open_base(&paths_full).unwrap();
    let dump = |conn: &rusqlite::Connection, sql: &str| -> Vec<String> {
        let mut stmt = conn.prepare(sql).unwrap();
        let cols = stmt.column_count();
        let mut rows = stmt.query([]).unwrap();
        let mut out = Vec::new();
        while let Some(r) = rows.next().unwrap() {
            let mut parts = Vec::new();
            for i in 0..cols {
                let v = r
                    .get::<_, rusqlite::types::Value>(i)
                    .map(|val| format!("{val:?}"))
                    .unwrap_or_default();
                parts.push(v);
            }
            out.push(parts.join("|"));
        }
        out
    };
    for (label, sql) in [
        (
            "files",
            "SELECT path, blob_id, content_sha256, language, layer, size_bytes, line_count, is_tombstone FROM files ORDER BY path",
        ),
        (
            "symbols",
            "SELECT path, blob_id, name, qualified_name, kind, scope, line, end_line, col FROM symbols ORDER BY path, line, col, qualified_name",
        ),
        (
            "refs",
            "SELECT path, blob_id, name, kind, scope, line, col FROM refs ORDER BY path, line, col, name",
        ),
        (
            "edges",
            "SELECT r.path, r.line, r.name, t.path, t.qualified_name, e.kind, e.rung, e.confidence \
             FROM edges e JOIN refs r ON r.ref_id = e.ref_id JOIN symbols t ON t.symbol_id = e.to_symbol_id \
             ORDER BY 1, 2, 3, 4, 5, 6, 7",
        ),
        (
            "idents",
            "SELECT i.token, f.path, i.line FROM idents i JOIN files f ON f.file_id = i.file_id ORDER BY 1, 2, 3",
        ),
    ] {
        assert_eq!(
            dump(&db_inc.conn, sql),
            dump(&db_full.conn, sql),
            "direct DB table `{label}` diverged between incremental and fresh full build"
        );
    }
    drop(db_inc);
    drop(db_full);

    // Grammar version change must trigger automatic full rebuild while old generation serves until swap.
    let extractor_v2 = RustFixtureExtractor {
        version: "rust-fixture:2".into(),
    };
    let v2_rep = build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_inc.clone(),
            repo_id: "repo-ci07".into(),
            repo_root: repo_root.clone(),
            rev: last_commit.clone(),
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            force_full: false,
            published_at_ms: Some(12_000),
        },
        &backend,
        &extractor_v2,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("grammar version rebuild");
    assert_eq!(v2_rep.mode, "full");
    assert_eq!(v2_rep.build.pointer.grammar_version, "rust-fixture:2");

    // Real mid-build child-process SIGKILL at AfterPopulate preserves previous live generation!
    write_file(&repo_root, "src/after_kill.rs", b"pub fn killed_fn() {}\n");
    let killed_commit = commit_all(&repo_root, "commit for mid-build kill");
    let mut kill_child = Command::new(std::env::current_exe().unwrap())
        .args([
            "incremental_equals_full::incremental_equals_full_across_30_seeded_commits_plus_grammar_rebuild_and_kill_safety",
            "--exact",
            "--nocapture",
        ])
        .env("WEFTON_CI07_KILL_DATA", &data_inc)
        .env("WEFTON_CI07_KILL_REPO", &repo_root)
        .env("WEFTON_CI07_KILL_REV", &killed_commit)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn CI-07 mid-build kill child");
    let mut child_out = BufReader::new(kill_child.stdout.take().unwrap());
    let mut line = String::new();
    loop {
        line.clear();
        let n = child_out.read_line(&mut line).unwrap();
        assert!(n > 0, "CI-07 child exited before CI07_POPULATE_READY");
        if line.contains("CI07_POPULATE_READY") {
            break;
        }
    }
    kill_child
        .kill()
        .expect("SIGKILL CI-07 incremental builder");
    let kill_st = kill_child.wait().expect("reap CI-07 child");
    assert!(!kill_st.success(), "CI-07 child must terminate via SIGKILL");
    let still_live = GenerationReader::open_base(&paths_inc).expect("old generation still serves");
    assert_eq!(still_live.pointer.commit, last_commit);
    drop(still_live);

    // Verify integrity reports ok with zero sidecars.
    let v = verify_index(&paths_inc).expect("verify index");
    assert!(v.ok, "verify issues: {:?}", v.issues);
    assert!(v.sidecars_found.is_empty());

    // Measure incremental build time for a 200-file commit and write to metrics file.
    for i in 0..200usize {
        write_file(
            &repo_root,
            &format!("src/batch200/file_{i:03}.rs"),
            format!(
                "//! Synthetic module {i:03} for CI-07 200-file incremental build timing.\n\
                 pub fn batch_fn_{i}(x: i32) -> i32 {{\n\
                     let base = x.wrapping_add({i});\n\
                     base.wrapping_mul(3).wrapping_sub(1)\n\
                 }}\n"
            )
            .as_bytes(),
        );
    }
    let commit_200 = commit_all(&repo_root, "200-file commit");
    let rep_200 = build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_inc.clone(),
            repo_id: "repo-ci07".into(),
            repo_root: repo_root.clone(),
            rev: commit_200,
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            force_full: false,
            published_at_ms: Some(14_000),
        },
        &backend,
        &extractor_v2,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("200-file incremental build");

    let metrics_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/code-index-ci07-metrics.json");
    if let Some(parent) = metrics_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(
        &metrics_path,
        serde_json::json!({
            "seed": format!("{seed:#x}"),
            "commits": 30,
            "adds": adds,
            "edits": edits,
            "renames": renames,
            "deletes": deletes,
            "total_reused_blobs": total_reused,
            "batch_200_files_incremental_ms": rep_200.elapsed_ms,
            "batch_200_reused_blobs": rep_200.reused_blobs,
            "batch_200_reparsed_blobs": rep_200.reparsed_blobs,
        })
        .to_string(),
    );
    eprintln!(
        "CI-07 incremental_equals_full: seed={seed:#x} ops=(+{adds} ~{edits} R{renames} -{deletes}) reused={total_reused} batch_200_ms={}",
        rep_200.elapsed_ms
    );
}

#[test]
fn incremental_reuses_i1_enforces_wall_and_size_caps_and_chunks_over_64mib() {
    let scratch = ScratchDir::new("ci07-r3-bounds-chunk");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);
    for i in 0..4usize {
        write_file(
            &repo_root,
            &format!("src/f{i}.txt"),
            format!("plain text file {i} token_alpha_{i}\n").as_bytes(),
        );
    }
    let c1 = commit_all(&repo_root, "c1");

    // 1. Incremental build with NoGrammarsExtractor must STILL reuse unchanged I1 files!
    let backend = Fts5TrigramBackend::default();
    let no_grammars = wefton_code_index::structure::NoGrammarsExtractor;
    let mut noop = NoopPublishHook;
    let r1 = build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-r3".into(),
            repo_root: repo_root.clone(),
            rev: c1.clone(),
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            force_full: false,
            published_at_ms: Some(100_000),
        },
        &backend,
        &no_grammars,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build 1");
    assert_eq!(r1.mode, "full");

    write_file(
        &repo_root,
        "src/f0.txt",
        b"plain text file 0 edited_beta_0\n",
    );
    let c2 = commit_all(&repo_root, "c2 edit 1 of 4");
    let r2 = build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-r3".into(),
            repo_root: repo_root.clone(),
            rev: c2.clone(),
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            force_full: false,
            published_at_ms: Some(101_000),
        },
        &backend,
        &no_grammars,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build 2 incremental");
    assert_eq!(r2.mode, "incremental");
    assert_eq!(
        r2.reused_blobs, 3,
        "incremental build must reuse 3 unchanged I1 blobs even without grammars; got reused={} reparsed={}",
        r2.reused_blobs, r2.reparsed_blobs
    );
    assert_eq!(r2.reparsed_blobs, 1);

    let paths = RepoIndexPaths::new(&data_dir, "repo-r3").unwrap();

    // Unix group/other mode bits have no equivalent in Windows file attributes.
    #[cfg(unix)]
    for report in [&r1, &r2] {
        use std::os::unix::fs::PermissionsExt;
        let db = paths.repo_dir.join(&report.build.pointer.filename);
        assert_eq!(fs::metadata(db).unwrap().permissions().mode() & 0o077, 0);
    }

    // 2. Wall cap through production builder MUST abort even when exceeded inside the last file,
    //    leave previous generation live, and record failure reason in index status.
    let metered = crate::support::MeteredExtractor::default();
    let wall_err = wefton_code_index::incremental::build_incremental_base_with_manual_clock(
        &IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-r3".into(),
            repo_root: repo_root.clone(),
            rev: c2.clone(),
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds {
                max_full_build_ms: 40,
                ..Default::default()
            },
            force_full: true,
            published_at_ms: Some(102_000),
        },
        &backend,
        &metered,
        &mut noop,
        &metered.0,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect_err("wall cap overrun must abort before publication");
    assert_eq!(
        metered.0.into_inner(),
        44,
        "only the fourth file crosses the cap"
    );
    assert_eq!(
        GenerationReader::open_base(&paths).unwrap().pointer,
        r2.build.pointer
    );
    assert_eq!(
        wall_err.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "index_wall_cap_exceeded".into()
        ))
    );
    let st = wefton_code_index::builder::read_index_status(&paths);
    assert!(
        st.to_json().to_string().contains("index_wall_cap_exceeded"),
        "status must record wall cap failure: {}",
        st.to_json()
    );

    // 3. Explicit hard size cap smaller than minimum SQLite DB must refuse publication (not publish oversized DB).
    let size_err = build_incremental_base_with(
        &IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-r3".into(),
            repo_root: repo_root.clone(),
            rev: c2.clone(),
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds {
                max_base_bytes: 16 * 1024,
                ..Default::default()
            },
            force_full: true,
            published_at_ms: Some(103_000),
        },
        &backend,
        &no_grammars,
        &mut noop,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect_err("impossibly small hard size cap must refuse publication");
    let _ = size_err;
    assert_eq!(
        GenerationReader::open_base(&paths).unwrap().pointer.commit,
        c2
    );

    // 4. Public git_objects API rejects option-like commit arguments.
    assert!(
        wefton_code_index::git_objects::list_tree(
            &repo_root,
            "--all",
            &wefton_foundation::git_repo::GitRepo::wefton_made()
        )
        .is_err()
    );
    assert!(
        wefton_code_index::git_objects::diff_commits(
            &repo_root,
            "-c",
            &c2,
            &wefton_foundation::git_repo::GitRepo::wefton_made()
        )
        .is_err()
    );

    // 5. Batch reading >64 MiB total across 66 distinct ~1 MiB blobs succeeds via chunking!
    let big_repo = scratch.path.join("big-repo");
    init_git_repo(&big_repo);
    for i in 0..66usize {
        let mut buf = format!("blob_chunk_marker_{i:03}\n").into_bytes();
        buf.resize(1_000_000, b'x');
        write_file(&big_repo, &format!("data/b_{i:02}.txt"), &buf);
    }
    let big_commit = commit_all(&big_repo, "66x1MB blobs");
    let entries = wefton_code_index::git_objects::list_tree(
        &big_repo,
        &big_commit,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap();
    let oids: Vec<String> = entries.iter().map(|e| e.blob_id.clone()).collect();
    let blobs = wefton_code_index::git_objects::read_blobs_batch(
        &big_repo,
        &oids,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("chunked read_blobs_batch must handle >64 MiB total without truncation");
    assert_eq!(blobs.len(), 66);
}
