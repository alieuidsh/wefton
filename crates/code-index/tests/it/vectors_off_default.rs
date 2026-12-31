//! ACCEPTANCE: default-off invariant check (`vectors_off_default`).
//! Verifies that with default settings, no vector encoder is loaded, zero rows exist in the
//! `vectors` table after a full build, `vectors_enabled` is `false` in DB metadata and status,
//! and `find related` answers cleanly via lexical I1 + structural I2 fusion without vectors.
//!
//! Full semantic paraphrase acceptance of the vectors work remains blocked on an approved working CPU
//! encoder (`crates/encoding/src/embedding_cpu.rs` returns `ErrorCode::Unsupported`).

use wefton_code_index::builder::{BaseBuildRequest, build_base_index, read_index_status};
use wefton_code_index::exclusions::ExclusionConfig;
use wefton_code_index::generations::{GenerationReader, RepoIndexPaths};
use wefton_code_index::query::{FindRequest, FindSubcommand};
use wefton_code_index::schema::get_meta;

use crate::support::{ScratchDir, commit_all, find, init_git_repo, write_file};

#[test]
fn vectors_off_by_default_zero_rows_and_related_works_without_encoder() {
    let tmp = ScratchDir::new("ci12-vectors-off");
    let data_dir = tmp.path.join("data");
    let repo_root = tmp.path.join("repo");
    init_git_repo(&repo_root);
    write_file(
        &repo_root,
        "src/billing.rs",
        b"pub fn compute_invoice_total(cents: u64) -> u64 {\n    cents + 100\n}\n",
    );
    write_file(
        &repo_root,
        "src/auth.rs",
        b"pub fn verify_session_token(token: &str) -> bool {\n    !token.is_empty()\n}\n",
    );
    write_file(
        &repo_root,
        "src/shipping.rs",
        b"pub fn estimate_parcel_weight(grams: u64) -> u64 {\n    grams + 50\n}\n",
    );
    write_file(
        &repo_root,
        "src/notes.rs",
        b"// mentions compute_invoice_total only in a comment without defining it\npub fn helper() {}\n",
    );
    let head = commit_all(&repo_root, "add multi-file billing repo");

    let built = build_base_index(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-vec".into(),
            repo_root: repo_root.clone(),
            rev: head,
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(90_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build base index");
    assert_eq!(built.indexed_files, 4);

    let paths = RepoIndexPaths::new(&data_dir, "repo-vec").unwrap();
    let opened = GenerationReader::open_base(&paths).expect("open base");
    let vec_rows: i64 = opened
        .conn
        .query_row("SELECT COUNT(*) FROM vectors", [], |r| r.get(0))
        .expect("count vectors");
    assert_eq!(
        vec_rows, 0,
        "vectors table must contain 0 rows under default configuration"
    );
    assert_eq!(
        get_meta(&opened.conn, "vectors_enabled")
            .unwrap()
            .as_deref(),
        Some("false")
    );

    let status = read_index_status(&paths);
    assert_eq!(status.state, "ready");
    assert!(!status.vectors_enabled);

    let mut req = FindRequest::new(
        FindSubcommand::Related,
        "compute_invoice_total",
        "repo-vec",
        paths.repo_dir,
    );
    req.repo_root = Some(repo_root.clone());
    req.worktree_root = Some(repo_root);
    let resp = find(&req).expect("find related must work with vectors off");
    assert_eq!(resp.envelope["index"], "ready");
    let results = resp.envelope["data"]["results"].as_array().unwrap();
    assert!(!results.is_empty());
    assert_eq!(results[0]["path"], "src/billing.rs");
}
