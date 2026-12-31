//! ACCEPTANCE: real-use verification over a real git repository.

use std::path::PathBuf;
use std::time::Instant;

use wefton_code_index::bounds::IndexBounds;
use wefton_code_index::builder::read_index_status;
use wefton_code_index::exclusions::ExclusionConfig;
use wefton_code_index::generations::{GenerationReader, RepoIndexPaths};
use wefton_code_index::incremental::{IncrementalBuildRequest, build_incremental_base};
use wefton_code_index::query::{FindRequest, FindSubcommand};
use wefton_code_index::text_layer::{
    ContentSource, Fts5TrigramBackend, search_literal, search_regex,
};

use crate::support::{ScratchDir, commit_all, find, init_git_repo, write_file};

#[test]
fn real_use_slice1_build_status_and_search() {
    let scratch = ScratchDir::new("slice1-realuse");
    let data_dir = scratch.path.join("data");

    let (repo_root, rev, literal_query, regex_query) =
        if let Ok(env_repo) = std::env::var("WEFTON_CODE_INDEX_REAL_REPO") {
            let rev = std::env::var("WEFTON_CODE_INDEX_REAL_REV").unwrap_or_else(|_| "HEAD".into());
            (
                PathBuf::from(env_repo),
                rev,
                "run_git_output_with_timeout".to_owned(),
                "pub fn\\s+installed_command_handlers".to_owned(),
            )
        } else {
            let repo = scratch.path.join("scratch-project");
            init_git_repo(&repo);
            write_file(
                &repo,
                "Cargo.toml",
                b"[package]\nname = \"smallmath\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
            );
            write_file(&repo, "Cargo.lock", b"version = 4\n");
            write_file(
                &repo,
                "src/lib.rs",
                b"pub fn triangular(n: u32) -> u64 { let n = n as u64; n * (n + 1) / 2 }\n\
                  pub fn open_immutable_readonly(path: &str) -> bool { !path.is_empty() }\n",
            );
            let commit = commit_all(&repo, "initial smallmath");
            (
                repo,
                commit,
                "triangular".to_owned(),
                "pub fn\\s+open_immutable_readonly".to_owned(),
            )
        };

    let t0 = Instant::now();
    let inc = build_incremental_base(
        &IncrementalBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "realuse-repo".into(),
            repo_root: repo_root.clone(),
            rev: rev.clone(),
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            force_full: false,
            published_at_ms: None,
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("real-use incremental base build");
    let report = inc.build;
    let build_ms = t0.elapsed().as_millis();

    let paths = RepoIndexPaths::new(&data_dir, "realuse-repo").unwrap();
    let status = read_index_status(&paths);
    assert_eq!(status.state, "ready");
    assert_eq!(
        status.index_commit.as_deref(),
        Some(report.pointer.commit.as_str())
    );

    // Exercise production `execute_find` (`symbol` + `text`) as well as low-level verified text search.
    let mut find_sym = FindRequest::for_paths(FindSubcommand::Symbol, &literal_query, &paths);
    find_sym.repo_root = Some(repo_root.clone());
    let sym_resp = find(&find_sym).expect("real-use execute_find symbol");
    assert_eq!(sym_resp.envelope["index"], "ready");
    assert!(
        !sym_resp.envelope["data"]["results"]
            .as_array()
            .unwrap()
            .is_empty(),
        "expected production find symbol hit for `{literal_query}`: {}",
        sym_resp.envelope
    );

    let opened = GenerationReader::open_base(&paths).expect("open read-only immutable base");
    let backend = Fts5TrigramBackend::default();
    let source = ContentSource::GitObjects {
        repo_root: &repo_root,
    };

    let t_lit = Instant::now();
    let lit = search_literal(
        &backend,
        &opened.conn,
        &literal_query,
        &source,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("real-use literal search");
    let lit_ms = t_lit.elapsed().as_millis();

    let t_re = Instant::now();
    let re = search_regex(
        &backend,
        &opened.conn,
        &regex_query,
        &source,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("real-use regex search");
    let re_ms = t_re.elapsed().as_millis();

    assert!(
        !lit.matches.is_empty(),
        "expected literal match for `{literal_query}`"
    );
    assert!(
        !re.matches.is_empty(),
        "expected regex match for `{regex_query}`"
    );

    let ratio = if report.indexed_text_bytes > 0 {
        report.db_size_bytes as f64 / report.indexed_text_bytes as f64
    } else {
        0.0
    };
    eprintln!(
        "SLICE1_REALUSE repo={} commit={} build_ms={} indexed_files={} i0_only={} skipped={} text_bytes={} db_bytes={} ratio={ratio:.2}x lit_hits={} lit_ms={} re_hits={} re_ms={} skip_counts={}",
        repo_root.display(),
        report.pointer.commit,
        build_ms,
        report.indexed_files,
        report.i0_only_files,
        report.skip_counts.total_skipped(),
        report.indexed_text_bytes,
        report.db_size_bytes,
        lit.matches.len(),
        lit_ms,
        re.matches.len(),
        re_ms,
        report.skip_counts.to_json()
    );
}
