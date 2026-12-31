//! ACCEPTANCE: poison_isolation: space A commits a fake symbol definition & deletes a base file.
//! space B & base never see it; reviewer of A sees it labelled `overlay` and respects deletion tombstones;
//! discard removes every row & file; wrong repo_id and wrong commit are refused; base_behind is detected).

use wefton_code_index::bounds::IndexBounds;
use wefton_code_index::builder::{BaseBuildRequest, build_base_index_with};
use wefton_code_index::exclusions::ExclusionConfig;
use wefton_code_index::generations::{NoopPublishHook, RepoIndexPaths, discard_space};
use wefton_code_index::incremental::{OverlayBuildRequest, build_space_overlay};
use wefton_code_index::query::{FindRequest, FindSubcommand};
use wefton_code_index::schema::set_meta;
use wefton_code_index::structure::{
    ExtractedSymbol, ExtractionOutcome, StructureExtractor, SymbolKind,
};
use wefton_code_index::text_layer::Fts5TrigramBackend;

use crate::support::{ScratchDir, commit_all, find_with, git, init_git_repo, write_file};

struct SimpleFnExtractor;

impl StructureExtractor for SimpleFnExtractor {
    fn grammar_version(&self) -> &str {
        "simple-fn:1"
    }

    fn extract(&self, path: &str, content: &[u8]) -> ExtractionOutcome {
        if !path.ends_with(".rs") {
            return ExtractionOutcome::UnsupportedLanguage;
        }
        let Ok(text) = std::str::from_utf8(content) else {
            return ExtractionOutcome::UnsupportedLanguage;
        };
        let scope = path.trim_end_matches(".rs").replace('/', "::");
        let mut symbols = Vec::new();
        for (idx, line) in text.lines().enumerate() {
            if let Some(rest) = line.trim().strip_prefix("pub fn ")
                && let Some(name) = rest.split('(').next()
            {
                let name = name.trim().to_owned();
                symbols.push(ExtractedSymbol {
                    qualified_name: format!("{scope}::{name}"),
                    name,
                    kind: SymbolKind::Function,
                    scope: scope.clone(),
                    line: (idx + 1) as u32,
                    end_line: (idx + 1) as u32,
                    col: 1,
                });
            }
        }
        ExtractionOutcome::Extracted {
            language: "rust".into(),
            symbols,
            refs: Vec::new(),
            has_error: false,
        }
    }
}

#[test]
fn poison_isolation_overlay_tombstones_reviewer_discard_and_meta_refusals() {
    let scratch = ScratchDir::new("ci08-poison");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);

    write_file(
        &repo_root,
        "src/auth.rs",
        b"pub fn verify_token() -> bool { true }\n",
    );
    write_file(
        &repo_root,
        "src/legacy.rs",
        b"pub fn legacy_fn() -> bool { false }\n",
    );
    let base_commit = commit_all(&repo_root, "base main");

    let backend = Fts5TrigramBackend::default();
    let extractor = SimpleFnExtractor;
    let mut hook = NoopPublishHook;

    build_base_index_with(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-iso".into(),
            repo_root: repo_root.clone(),
            rev: base_commit.clone(),
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(20_000),
        },
        &backend,
        &extractor,
        &mut hook,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build base");

    // Space A commits a poisoned definition of `verify_token` AND deletes `src/legacy.rs`.
    git(&repo_root, &["checkout", "-b", "space-a"]);
    write_file(
        &repo_root,
        "src/poison.rs",
        b"pub fn verify_token() -> bool { /* POISON_SPACE_A */ true }\n",
    );
    std::fs::remove_file(repo_root.join("src/legacy.rs")).unwrap();
    let commit_a = commit_all(&repo_root, "space-a poison + delete");

    // Space B branches cleanly from base without Space A's changes.
    git(&repo_root, &["checkout", "-b", "space-b", &base_commit]);
    write_file(
        &repo_root,
        "src/clean_b.rs",
        b"pub fn space_b_fn() -> u32 { 7 }\n",
    );
    let commit_b = commit_all(&repo_root, "space-b clean");

    let ov_a = build_space_overlay(
        &OverlayBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-iso".into(),
            space_id: "space-a".into(),
            repo_root: repo_root.clone(),
            space_rev: commit_a.clone(),
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            published_at_ms: Some(21_000),
        },
        &backend,
        &extractor,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build space-a overlay");
    assert_eq!(ov_a.changed_files, 1);
    assert_eq!(ov_a.tombstone_files, 1);

    build_space_overlay(
        &OverlayBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-iso".into(),
            space_id: "space-b".into(),
            repo_root: repo_root.clone(),
            space_rev: commit_b,
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            published_at_ms: Some(22_000),
        },
        &backend,
        &extractor,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build space-b overlay");

    let paths = RepoIndexPaths::new(&data_dir, "repo-iso").unwrap();

    // 1. Base query NEVER sees Space A's poison and still sees `src/legacy.rs`.
    let base_sym = find_with(
        &FindRequest::for_paths(FindSubcommand::Symbol, "verify_token", &paths),
        &backend,
        &extractor,
    )
    .expect("base query");
    let base_res = base_sym.envelope["data"]["results"].as_array().unwrap();
    assert_eq!(base_res.len(), 1);
    assert_eq!(base_res[0]["path"], "src/auth.rs");
    assert_eq!(base_res[0]["source"], "base");

    // 2. Space B query NEVER sees Space A's poison.
    let mut req_b = FindRequest::for_paths(FindSubcommand::Symbol, "verify_token", &paths);
    req_b.space_id = Some("space-b".into());
    let b_sym = find_with(&req_b, &backend, &extractor).expect("space-b query");
    let b_res = b_sym.envelope["data"]["results"].as_array().unwrap();
    assert_eq!(b_res.len(), 1);
    assert_eq!(b_res[0]["path"], "src/auth.rs");

    // 3. Reviewer space of A sees BOTH base `src/auth.rs` (source: base) AND `src/poison.rs` (source: overlay).
    let mut req_rev = FindRequest::for_paths(FindSubcommand::Symbol, "verify_token", &paths);
    req_rev.space_id = Some("space-a".into());
    let rev_sym = find_with(&req_rev, &backend, &extractor).expect("reviewer of A query");
    let rev_res = rev_sym.envelope["data"]["results"].as_array().unwrap();
    assert_eq!(
        rev_res.len(),
        2,
        "reviewer must see base + overlay: {rev_res:?}"
    );
    assert!(
        rev_res
            .iter()
            .any(|r| r["path"] == "src/auth.rs" && r["source"] == "base")
    );
    assert!(
        rev_res
            .iter()
            .any(|r| r["path"] == "src/poison.rs" && r["source"] == "overlay")
    );

    // 4. Deleted path `src/legacy.rs` in Space A is NOT returned from base (tombstone!).
    let mut req_dead = FindRequest::for_paths(FindSubcommand::Symbol, "legacy_fn", &paths);
    req_dead.space_id = Some("space-a".into());
    let dead_res = find_with(&req_dead, &backend, &extractor).expect("tombstone query");
    assert!(
        dead_res.envelope["data"]["results"]
            .as_array()
            .unwrap()
            .is_empty(),
        "tombstoned file must not be returned from base"
    );

    // 5. Advance base commit -> Space A overlay now reports `base_behind: true`.
    git(&repo_root, &["checkout", "main"]);
    write_file(&repo_root, "src/new_main.rs", b"pub fn main_moved() {}\n");
    let base_commit_2 = commit_all(&repo_root, "base moved");
    build_base_index_with(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-iso".into(),
            repo_root: repo_root.clone(),
            rev: base_commit_2,
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(23_000),
        },
        &backend,
        &extractor,
        &mut hook,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("rebuild base 2");
    let behind_res = find_with(&req_rev, &backend, &extractor).expect("base_behind query");
    assert_eq!(behind_res.envelope["base_behind"], true);
    let mut callers = FindRequest::for_paths(FindSubcommand::Callers, "verify_token", &paths);
    callers.space_id = Some("space-a".into());
    let answer = find_with(&callers, &backend, &extractor).expect("behind callers query");
    assert_eq!(answer.envelope["partial"], true, "{}", answer.envelope);
    let notice = answer.envelope["notice"].as_str().unwrap_or_default();
    assert!(
        notice.contains("main index is newer than the branch index")
            && notice.contains("wefton index build --space")
            && notice.contains("主線索引比分支索引新"),
        "{}",
        answer.envelope
    );

    // 6. Discard Space A -> zero files and zero rows of Space A remain.
    let removed = discard_space(&paths, "space-a").expect("discard space-a");
    assert!(removed.iter().any(|n| n == "CURRENT-space-a"));
    assert!(removed.iter().any(|n| n.starts_with("space-space-a-")));
    assert!(!paths.overlay_pointer_path("space-a").unwrap().exists());
    assert!(!ov_a.db_path.exists());
    let after_discard = find_with(&req_rev, &backend, &extractor).expect("after discard");
    let after_arr = after_discard.envelope["data"]["results"]
        .as_array()
        .unwrap();
    assert!(
        !after_arr.iter().any(|r| r["path"] == "src/poison.rs"),
        "discarded overlay rows must not remain"
    );

    // 7. Wrong repo_id and wrong commit in DB meta are refused with named errors.
    let mut wrong_repo_req = FindRequest::new(
        FindSubcommand::Files,
        "",
        "different-repo-id",
        paths.repo_dir.clone(),
    );
    wrong_repo_req.byte_budget = 4_000;
    let err = find_with(&wrong_repo_req, &backend, &extractor)
        .expect_err("wrong repo_id must be refused");
    assert_eq!(
        err.details.get("reason").and_then(|v| match v {
            wefton_foundation::core_error::JsonValue::String(s) => Some(s.as_str()),
            _ => None,
        }),
        Some("index_repo_id_mismatch")
    );

    let live_ptr =
        wefton_code_index::generations::GenerationPointer::read_file(&paths.base_pointer_path())
            .unwrap();
    let rw = rusqlite::Connection::open(paths.repo_dir.join(&live_ptr.filename)).unwrap();
    set_meta(
        &rw,
        "commit_oid",
        "0000000000000000000000000000000000000000",
    )
    .unwrap();
    drop(rw);
    let err2 = find_with(
        &FindRequest::for_paths(FindSubcommand::Files, "", &paths),
        &backend,
        &extractor,
    )
    .expect_err("wrong commit must be refused");
    assert_eq!(
        err2.details.get("reason").and_then(|v| match v {
            wefton_foundation::core_error::JsonValue::String(s) => Some(s.as_str()),
            _ => None,
        }),
        Some("index_commit_mismatch")
    );
}

#[test]
fn discard_space_protects_hyphenated_sibling_and_fails_closed_on_corrupt_or_active_lease() {
    let scratch = ScratchDir::new("ci08-discard-sibling");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);
    write_file(&repo_root, "src/base.rs", b"pub fn base_only() {}\n");
    let base_commit = commit_all(&repo_root, "base");

    let backend = Fts5TrigramBackend::default();
    let extractor = SimpleFnExtractor;
    let mut hook = NoopPublishHook;
    build_base_index_with(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-sib".into(),
            repo_root: repo_root.clone(),
            rev: base_commit.clone(),
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(30_000),
        },
        &backend,
        &extractor,
        &mut hook,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build base");

    git(&repo_root, &["checkout", "-b", "sp-a"]);
    write_file(&repo_root, "src/a.rs", b"pub fn only_a() {}\n");
    let commit_a = commit_all(&repo_root, "commit a");

    git(&repo_root, &["checkout", "-b", "sp-a-b", &base_commit]);
    write_file(&repo_root, "src/ab.rs", b"pub fn only_ab() {}\n");
    let commit_ab = commit_all(&repo_root, "commit a-b");

    let ov_a = build_space_overlay(
        &OverlayBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-sib".into(),
            space_id: "a".into(),
            repo_root: repo_root.clone(),
            space_rev: commit_a,
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            published_at_ms: Some(31_000),
        },
        &backend,
        &extractor,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("overlay a");

    let ov_ab = build_space_overlay(
        &OverlayBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-sib".into(),
            space_id: "a-b".into(),
            repo_root: repo_root.clone(),
            space_rev: commit_ab,
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds::default(),
            published_at_ms: Some(32_000),
        },
        &backend,
        &extractor,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("overlay a-b");

    let paths = RepoIndexPaths::new(&data_dir, "repo-sib").unwrap();

    // 1. Corrupt lease must prevent discard_space("a") from deleting ANYTHING.
    std::fs::create_dir_all(paths.leases_dir()).unwrap();
    let bad_lease = paths.leases_dir().join("lease-bad.json");
    std::fs::write(&bad_lease, b"{corrupt").unwrap();
    assert!(
        discard_space(&paths, "a").is_err(),
        "corrupt lease must fail discard_space closed"
    );
    assert!(paths.overlay_pointer_path("a").unwrap().exists());
    assert!(ov_a.db_path.exists());
    assert!(paths.overlay_pointer_path("a-b").unwrap().exists());
    assert!(ov_ab.db_path.exists());
    std::fs::remove_file(&bad_lease).unwrap();

    // 2. Active lease on space "a" must prevent discard_space("a") from deleting it.
    let lease_a = wefton_code_index::generations::ReaderLease::acquire(
        &paths,
        &ov_a.pointer.filename,
        60_000,
    )
    .expect("acquire lease on a");
    assert!(
        discard_space(&paths, "a").is_err(),
        "active lease on space `a` must prevent discard_space"
    );
    assert!(paths.overlay_pointer_path("a").unwrap().exists());
    assert!(ov_a.db_path.exists());
    drop(lease_a);

    // 3. Discarding space "a" MUST delete ONLY space "a", leaving sibling "a-b" intact and queryable!
    let removed = discard_space(&paths, "a").expect("discard a");
    assert!(removed.contains(&"CURRENT-a".to_owned()));
    assert!(removed.contains(&ov_a.pointer.filename));
    assert!(!removed.contains(&ov_ab.pointer.filename));
    assert!(!paths.overlay_pointer_path("a").unwrap().exists());
    assert!(!ov_a.db_path.exists());
    assert!(
        paths.overlay_pointer_path("a-b").unwrap().exists(),
        "sibling CURRENT-a-b must remain"
    );
    assert!(ov_ab.db_path.exists(), "sibling space-a-b DB must remain");

    let mut req_ab = FindRequest::for_paths(FindSubcommand::Symbol, "only_ab", &paths);
    req_ab.space_id = Some("a-b".into());
    let resp = find_with(&req_ab, &backend, &extractor).expect("query sibling a-b");
    assert_eq!(resp.envelope["data"]["results"][0]["path"], "src/ab.rs");
}

#[test]
fn overlay_suppresses_excluded_modifications_omits_nonbase_deletes_and_enforces_bounds() {
    let scratch = ScratchDir::new("ci08-ov-excl-bounds");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);
    write_file(&repo_root, "src/keep.rs", b"pub fn old_keep_fn() {}\n");
    write_file(&repo_root, "src/other.rs", b"pub fn other_fn() {}\n");
    write_file(&repo_root, "Cargo.lock", b"lock v1\n");
    let base_commit = commit_all(&repo_root, "base");

    let backend = Fts5TrigramBackend::default();
    let extractor = SimpleFnExtractor;
    let mut hook = NoopPublishHook;
    build_base_index_with(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-ovb".into(),
            repo_root: repo_root.clone(),
            rev: base_commit.clone(),
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(40_000),
        },
        &backend,
        &extractor,
        &mut hook,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build base");

    // Space modifies `src/keep.rs` (which will be excluded!) and deletes `Cargo.lock` (never indexed in base).
    git(&repo_root, &["checkout", "-b", "sp-excl"]);
    write_file(
        &repo_root,
        "src/keep.rs",
        b"pub fn new_excluded_keep() {}\n",
    );
    std::fs::remove_file(repo_root.join("Cargo.lock")).unwrap();
    let c_excl = commit_all(&repo_root, "modify keep + delete Cargo.lock");

    let ov = build_space_overlay(
        &OverlayBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-ovb".into(),
            space_id: "sp-excl".into(),
            repo_root: repo_root.clone(),
            space_rev: c_excl,
            exclusions: ExclusionConfig {
                user_patterns: vec!["src/keep.rs".into()],
                ..Default::default()
            },
            bounds: IndexBounds::default(),
            published_at_ms: Some(41_000),
        },
        &backend,
        &extractor,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build overlay with excluded modification");
    assert_eq!(ov.skip_counts.user_excluded, 1);

    let paths = RepoIndexPaths::new(&data_dir, "repo-ovb").unwrap();
    // 1. Index-only `find files` MUST NOT fall through to stale base row `src/keep.rs`!
    let mut req_files = FindRequest::for_paths(FindSubcommand::Files, "src/keep.rs", &paths);
    req_files.space_id = Some("sp-excl".into());
    let ans = find_with(&req_files, &backend, &extractor).expect("find files");
    assert!(
        ans.envelope["data"]["results"]
            .as_array()
            .unwrap()
            .is_empty(),
        "excluded modification must suppress stale base row via tombstone; got: {}",
        ans.encoded_json
    );
    // 2. Deleted `Cargo.lock` (never in base) MUST NOT be persisted as a tombstone in overlay DB!
    let ov_open =
        wefton_code_index::generations::GenerationReader::open_overlay(&paths, "sp-excl").unwrap();
    let lock_tomb: i64 = ov_open
        .conn
        .query_row(
            "SELECT COUNT(*) FROM files WHERE path = 'Cargo.lock'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        lock_tomb, 0,
        "non-base deleted excluded file must not be persisted as tombstone"
    );
    drop(ov_open);

    // 3. Overlay `max_files` cap must truncate changed files and mark degraded: file_cap.
    git(&repo_root, &["checkout", "-b", "sp-many", &base_commit]);
    for i in 0..4usize {
        write_file(&repo_root, &format!("src/m_{i}.rs"), b"pub fn m() {}\n");
    }
    let c_many = commit_all(&repo_root, "4 changed files");
    let ov_cap = build_space_overlay(
        &OverlayBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-ovb".into(),
            space_id: "sp-many".into(),
            repo_root: repo_root.clone(),
            space_rev: c_many.clone(),
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds {
                max_files: 1,
                ..Default::default()
            },
            published_at_ms: Some(42_000),
        },
        &backend,
        &extractor,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("overlay file_cap");
    assert_eq!(ov_cap.changed_files, 1);
    assert_eq!(ov_cap.degraded_reason.as_deref(), Some("file_cap"));

    // 4. Overlay hard size cap smaller than minimum DB must fail without publishing oversized DB.
    let ov_size_err = build_space_overlay(
        &OverlayBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-ovb".into(),
            space_id: "sp-many".into(),
            repo_root: repo_root.clone(),
            space_rev: c_many,
            exclusions: ExclusionConfig::default(),
            bounds: IndexBounds {
                max_overlay_bytes: 16 * 1024,
                ..Default::default()
            },
            published_at_ms: Some(43_000),
        },
        &backend,
        &extractor,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    );
    assert!(
        ov_size_err.is_err(),
        "impossibly small max_overlay_bytes must refuse publication"
    );
}
