//! ACCEPTANCE: find_contract: all 9 find subcommands validated against JSON envelope schema.
//! in success/empty/stale/absent cases, uncommitted rename -> source: live, deleted definition ->
//! dropped_stale, byte-budget min/max & cursor paging visiting every row once, malformed cursor
//! refusal, index dir removed -> index: absent still answers within live-scan budget).

use std::collections::BTreeSet;
use std::fs;

use serde_json::Value;
use wefton_code_index::builder::{BaseBuildRequest, build_base_index_with};
use wefton_code_index::exclusions::ExclusionConfig;
use wefton_code_index::generations::{NoopPublishHook, RepoIndexPaths};
use wefton_code_index::query::{FindRequest, FindSubcommand};
use wefton_code_index::query_live::{MAX_BYTE_BUDGET, MIN_BYTE_BUDGET};
use wefton_code_index::structure::{
    EdgeKind, ExtractedRef, ExtractedSymbol, ExtractionOutcome, StructureExtractor, SymbolKind,
};
use wefton_code_index::text_layer::Fts5TrigramBackend;

use crate::support::{ScratchDir, commit_all, find_with, init_git_repo, write_file};

struct ContractExtractor;

impl StructureExtractor for ContractExtractor {
    fn grammar_version(&self) -> &str {
        "contract:1"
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
        let mut refs = Vec::new();
        let mut cur: Option<String> = None;
        for (i, line) in text.lines().enumerate() {
            let ln = (i + 1) as u32;
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("pub fn ")
                && let Some(name) = rest.split('(').next()
            {
                let name = name.trim().to_owned();
                let q = format!("{scope}::{name}");
                symbols.push(ExtractedSymbol {
                    name,
                    qualified_name: q.clone(),
                    kind: SymbolKind::Function,
                    scope: scope.clone(),
                    line: ln,
                    end_line: ln,
                    col: 1,
                });
                cur = Some(q);
            } else if let Some(rest) = t.strip_prefix("call(")
                && let Some(callee) = rest.split(')').next()
            {
                refs.push(ExtractedRef {
                    name: callee.trim().to_owned(),
                    kind: EdgeKind::Call,
                    scope: scope.clone(),
                    caller_qualified_name: cur.clone(),
                    line: ln,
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

fn assert_envelope_schema(val: &Value) {
    assert_eq!(val["ok"], true, "envelope ok must be true: {val}");
    let results = val["data"]["results"]
        .as_array()
        .expect("data.results must be array");
    for item in results {
        assert!(item["path"].is_string(), "missing path: {item}");
        assert!(item["line"].is_u64(), "missing line: {item}");
        let src = item["source"].as_str().expect("missing source");
        assert!(
            matches!(src, "base" | "overlay" | "live"),
            "invalid source: {src}"
        );
        assert!(item["confidence"].is_string(), "missing confidence: {item}");
    }
    assert!(val["partial"].is_boolean(), "missing partial: {val}");
    assert!(
        val["next_cursor"].is_null() || val["next_cursor"].is_string(),
        "next_cursor must be null or string: {val}"
    );
}

#[test]
fn find_contract_all_9_commands_live_rename_dropped_stale_paging_and_absent_degrade() {
    let scratch = ScratchDir::new("ci09-contract");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);

    write_file(
        &repo_root,
        "src/core.rs",
        b"pub fn core_leaf() -> u32 { 1 }\npub fn to_be_deleted() -> u32 { 2 }\n",
    );
    write_file(
        &repo_root,
        "src/mid.rs",
        b"pub fn mid_caller() -> u32 {\n    call(core_leaf)\n    1\n}\n",
    );
    write_file(
        &repo_root,
        "src/top.rs",
        b"pub fn top_entry() -> u32 {\n    call(mid_caller)\n    1\n}\n",
    );
    for i in 0..18usize {
        write_file(
            &repo_root,
            &format!("src/page_{i:02}.rs"),
            format!("pub fn paged_item() -> usize {{ /* PAGING_NEEDLE_{i:02} */ {i} }}\n")
                .as_bytes(),
        );
    }
    let commit = commit_all(&repo_root, "contract base");

    let backend = Fts5TrigramBackend::default();
    let extractor = ContractExtractor;
    let mut hook = NoopPublishHook;
    build_base_index_with(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-c9".into(),
            repo_root: repo_root.clone(),
            rev: commit,
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(30_000),
        },
        &backend,
        &extractor,
        &mut hook,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build base");
    let paths = RepoIndexPaths::new(&data_dir, "repo-c9").unwrap();

    // 1. All 9 subcommands validate against schema in success + empty cases.
    let cases: &[(FindSubcommand, &str)] = &[
        (FindSubcommand::Symbol, "core_leaf"),
        (FindSubcommand::Refs, "core_leaf"),
        (FindSubcommand::Callers, "core_leaf"),
        (FindSubcommand::Callees, "mid_caller"),
        (FindSubcommand::Impact, "core_leaf"),
        (FindSubcommand::Text, "PAGING_NEEDLE_01"),
        (FindSubcommand::Files, "core.rs"),
        (FindSubcommand::Related, "core_leaf"),
        (FindSubcommand::Outline, "src/core.rs"),
    ];
    for &(sub, q) in cases {
        let mut req = FindRequest::for_paths(sub, q, &paths);
        req.worktree_root = Some(repo_root.clone());
        let resp = find_with(&req, &backend, &extractor).unwrap();
        assert_envelope_schema(&resp.envelope);
        assert_eq!(resp.envelope["index"], "ready");
        assert!(
            !resp.envelope["data"]["results"]
                .as_array()
                .unwrap()
                .is_empty(),
            "{sub:?} {q:?} expected non-empty hit"
        );
        assert!(resp.encoded_json.len() <= req.byte_budget);

        // Empty case.
        let mut empty_req = FindRequest::for_paths(sub, "never_matches_zzzz_9999", &paths);
        empty_req.worktree_root = Some(repo_root.clone());
        let empty_resp = find_with(&empty_req, &backend, &extractor).unwrap();
        assert_envelope_schema(&empty_resp.envelope);
        assert!(
            empty_resp.envelope["data"]["results"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }

    // 2. Byte budget bounds validation (128..=64000) and malformed cursor refusal.
    let mut too_small = FindRequest::for_paths(FindSubcommand::Files, "", &paths);
    too_small.byte_budget = MIN_BYTE_BUDGET - 1;
    assert!(find_with(&too_small, &backend, &extractor).is_err());

    let mut too_big = FindRequest::for_paths(FindSubcommand::Files, "", &paths);
    too_big.byte_budget = MAX_BYTE_BUDGET + 1;
    assert!(find_with(&too_big, &backend, &extractor).is_err());

    let mut min_req =
        FindRequest::for_paths(FindSubcommand::Files, "never_matches_min_128", &paths);
    min_req.byte_budget = MIN_BYTE_BUDGET;
    let min_resp = find_with(&min_req, &backend, &extractor).expect("empty min budget ok");
    assert!(min_resp.encoded_json.len() <= MIN_BYTE_BUDGET);

    let mut max_req = FindRequest::for_paths(FindSubcommand::Files, "", &paths);
    max_req.byte_budget = MAX_BYTE_BUDGET;
    let max_resp = find_with(&max_req, &backend, &extractor).expect("max budget ok");
    assert!(max_resp.encoded_json.len() <= MAX_BYTE_BUDGET);

    let mut bad_cursor = FindRequest::for_paths(FindSubcommand::Files, "", &paths);
    bad_cursor.cursor = Some("not-a-valid-cursor".into());
    let cur_err =
        find_with(&bad_cursor, &backend, &extractor).expect_err("malformed cursor must be refused");
    assert_eq!(
        cur_err.details.get("reason").and_then(|v| match v {
            wefton_foundation::core_error::JsonValue::String(s) => Some(s.as_str()),
            _ => None,
        }),
        Some("find_invalid_cursor")
    );

    // 3. Cursor paging under a tight 650-byte budget visits EVERY matching row EXACTLY ONCE!
    let mut visited: Vec<String> = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0usize;
    loop {
        let mut req = FindRequest::for_paths(FindSubcommand::Symbol, "paged_item", &paths);
        req.worktree_root = Some(repo_root.clone());
        req.byte_budget = 650;
        req.cursor = cursor.clone();
        let resp = find_with(&req, &backend, &extractor).expect("page ok");
        assert!(
            resp.encoded_json.len() <= 650,
            "page exceeded byte budget: {} > 650",
            resp.encoded_json.len()
        );
        for item in resp.envelope["data"]["results"].as_array().unwrap() {
            visited.push(item["path"].as_str().unwrap().to_owned());
        }
        pages += 1;
        cursor = resp.envelope["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
        assert!(pages < 50, "pagination loop did not terminate");
    }
    let unique: BTreeSet<_> = visited.iter().cloned().collect();
    assert_eq!(visited.len(), 18, "must visit all 18 rows");
    assert_eq!(unique.len(), 18, "must visit every row exactly once");
    assert!(pages >= 2, "tight byte budget must span multiple pages");

    // 4. Uncommitted rename + deleted definition:
    //    - Rename `core_leaf` -> `core_renamed_live` in worktree -> found with `source: live`.
    //    - Delete `to_be_deleted` from `src/core.rs` -> dropped and counted in `dropped_stale`.
    write_file(
        &repo_root,
        "src/core.rs",
        b"pub fn core_renamed_live() -> u32 { 1 }\n",
    );
    let mut rename_req =
        FindRequest::for_paths(FindSubcommand::Symbol, "core_renamed_live", &paths);
    rename_req.worktree_root = Some(repo_root.clone());
    let rename_resp = find_with(&rename_req, &backend, &extractor).unwrap();
    assert_envelope_schema(&rename_resp.envelope);
    let r_items = rename_resp.envelope["data"]["results"].as_array().unwrap();
    assert_eq!(r_items.len(), 1);
    assert_eq!(r_items[0]["source"], "live");
    assert_eq!(r_items[0]["path"], "src/core.rs");

    let mut del_req = FindRequest::for_paths(FindSubcommand::Symbol, "to_be_deleted", &paths);
    del_req.worktree_root = Some(repo_root.clone());
    let del_resp = find_with(&del_req, &backend, &extractor).unwrap();
    assert_envelope_schema(&del_resp.envelope);
    assert!(
        del_resp.envelope["data"]["results"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        del_resp.envelope["dropped_stale"].as_u64().unwrap() >= 1,
        "deleted definition must increment dropped_stale: {}",
        del_resp.envelope
    );

    // 5. Remove the entire index directory -> every command STILL answers cleanly with `index: absent`!
    fs::remove_dir_all(data_dir.join("index")).unwrap();
    for &sub in FindSubcommand::ALL {
        let q = match sub {
            FindSubcommand::Text => "PAGING_NEEDLE_01",
            FindSubcommand::Files => "page_01",
            FindSubcommand::Outline => "src/core.rs",
            _ => "core_renamed_live",
        };
        let mut req = FindRequest::for_paths(sub, q, &paths);
        req.worktree_root = Some(repo_root.clone());
        let resp = find_with(&req, &backend, &extractor).expect("absent degrade answers");
        assert_envelope_schema(&resp.envelope);
        assert_eq!(resp.envelope["index"], "absent");
        let missing = FindRequest::for_paths(sub, "not_found", &paths);
        let page = find_with(&missing, &backend, &extractor).unwrap().envelope;
        assert_eq!(
            page["notice"]
                .as_str()
                .unwrap_or("")
                .contains("wefton index build"),
            !matches!(sub, FindSubcommand::Text | FindSubcommand::Files),
            "{sub:?}: {page}"
        );
        assert!(resp.encoded_json.len() <= req.byte_budget);
    }
}

#[test]
fn find_live_head_ahead_symlink_safety_paging_progress_and_structural_precision() {
    let scratch = ScratchDir::new("ci09-r3-red");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    let outside_dir = scratch.path.join("outside");
    fs::create_dir_all(&outside_dir).unwrap();
    let outside_secret = outside_dir.join("host_secret.txt");
    fs::write(&outside_secret, b"OUTSIDE_SYMLINK_SECRET_MARKER_999\n").unwrap();

    init_git_repo(&repo_root);
    write_file(
        &repo_root,
        "src/a.rs",
        b"pub fn shared_name() -> u32 { 1 }\npub fn caller_a() -> u32 {\n    call(src::a::shared_name)\n    1\n}\n",
    );
    write_file(
        &repo_root,
        "src/b.rs",
        b"pub fn shared_name() -> u32 { 2 }\npub fn caller_b() -> u32 {\n    call(src::b::shared_name)\n    2\n}\n",
    );
    write_file(
        &repo_root,
        "src/leaf.rs",
        b"pub fn leaf_target() -> u32 { 0 }\n",
    );
    write_file(
        &repo_root,
        "src/mid_a.rs",
        b"pub fn shared_mid() -> u32 {\n    call(leaf_target)\n    1\n}\n",
    );
    write_file(
        &repo_root,
        "src/mid_b.rs",
        b"pub fn shared_mid() -> u32 { 99 }\n",
    );
    write_file(
        &repo_root,
        "src/top_a.rs",
        b"pub fn top_calls_mid_a() -> u32 {\n    call(src::mid_a::shared_mid)\n    1\n}\n",
    );
    write_file(
        &repo_root,
        "src/top_b.rs",
        b"pub fn top_calls_mid_b() -> u32 {\n    call(src::mid_b::shared_mid)\n    2\n}\n",
    );
    let c1 = commit_all(&repo_root, "c1");

    let backend = Fts5TrigramBackend::default();
    let extractor = ContractExtractor;
    let mut hook = NoopPublishHook;
    build_base_index_with(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-r3".into(),
            repo_root: repo_root.clone(),
            rev: c1.clone(),
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(10_000),
        },
        &backend,
        &extractor,
        &mut hook,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build base c1");
    let paths = RepoIndexPaths::new(&data_dir, "repo-r3").unwrap();

    // 1. Ambiguous bare-name `find symbol` must NOT report `exact`/`high`.
    let mut sym_req = FindRequest::for_paths(FindSubcommand::Symbol, "shared_name", &paths);
    sym_req.worktree_root = Some(repo_root.clone());
    let sym_resp = find_with(&sym_req, &backend, &extractor).unwrap();
    let sym_items = sym_resp.envelope["data"]["results"].as_array().unwrap();
    assert_eq!(sym_items.len(), 2);
    assert!(
        sym_items
            .iter()
            .all(|it| it["rung"] == "name" && it["confidence"] == "lead"),
        "ambiguous bare-name symbol match must be rung=name/confidence=lead: {sym_items:?}"
    );

    // 2. `find impact` hop 2 must query by exact symbol_id, NOT short name `shared_mid` (which would drag in `top_calls_mid_b`).
    let mut imp_req = FindRequest::for_paths(FindSubcommand::Impact, "leaf_target", &paths);
    imp_req.worktree_root = Some(repo_root.clone());
    let imp_resp = find_with(&imp_req, &backend, &extractor).unwrap();
    let imp_names: Vec<&str> = imp_resp.envelope["data"]["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["name"].as_str())
        .collect();
    assert!(
        imp_names.iter().any(|n| n.contains("top_calls_mid_a")),
        "impact must include real hop-2 caller top_calls_mid_a: {imp_names:?}"
    );
    assert!(
        !imp_names.iter().any(|n| n.contains("top_calls_mid_b")),
        "impact hop-2 must NOT drag in unrelated same-short-name caller top_calls_mid_b: {imp_names:?}"
    );

    // 3. Budget 128 on non-empty results where 1 row cannot fit MUST return typed error,
    //    NEVER a non-advancing cursor (`v1:0:...`)!
    let mut tiny_req = FindRequest::for_paths(FindSubcommand::Files, "src/", &paths);
    tiny_req.byte_budget = MIN_BYTE_BUDGET;
    let tiny_res = find_with(&tiny_req, &backend, &extractor);
    match tiny_res {
        Ok(resp) => {
            let items = resp.envelope["data"]["results"].as_array().unwrap();
            assert!(
                !items.is_empty(),
                "must never return empty results with a non-advancing cursor: {}",
                resp.envelope
            );
            assert!(
                !resp.envelope["next_cursor"]
                    .as_str()
                    .is_some_and(|c| c.starts_with("v1:0:")),
                "cursor must strictly advance"
            );
        }
        Err(err) => {
            assert_eq!(
                err.details.get("reason").and_then(|v| match v {
                    wefton_foundation::core_error::JsonValue::String(s) => Some(s.as_str()),
                    _ => None,
                }),
                Some("find_byte_budget_too_small"),
                "unexpected error at 128-byte budget: {err:?}"
            );
        }
    }

    // 4. Cursor paging across a generation rebuild MUST invalidate the old cursor!
    let mut page1_req = FindRequest::for_paths(FindSubcommand::Files, "src/", &paths);
    page1_req.byte_budget = 250;
    let page1 = find_with(&page1_req, &backend, &extractor).unwrap();
    let cur1 = page1.envelope["next_cursor"]
        .as_str()
        .expect("page1 must return next_cursor")
        .to_owned();
    build_base_index_with(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-r3".into(),
            repo_root: repo_root.clone(),
            rev: c1,
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(20_000),
        },
        &backend,
        &extractor,
        &mut hook,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("republish base");
    let mut page2_req = FindRequest::for_paths(FindSubcommand::Files, "src/", &paths);
    page2_req.byte_budget = 250;
    page2_req.cursor = Some(cur1);
    let stale_cur_err = find_with(&page2_req, &backend, &extractor)
        .expect_err("cursor from older generation must be rejected");
    assert_eq!(
        stale_cur_err.details.get("reason").and_then(|v| match v {
            wefton_foundation::core_error::JsonValue::String(s) => Some(s.as_str()),
            _ => None,
        }),
        Some("find_invalid_cursor")
    );

    // 5. Clean committed HEAD ahead of index (worktree is 100% clean, zero dirty files!)
    //    MUST still find committed changes via live diff scan and drop deleted paths!
    write_file(
        &repo_root,
        "src/new_committed_c2.rs",
        b"pub fn committed_c2_symbol() -> u32 { /* COMMITTED_C2_TOKEN */ 42 }\n",
    );
    fs::remove_file(repo_root.join("src/top_b.rs")).unwrap();
    let _c2 = commit_all(&repo_root, "c2 clean ahead of index");
    let mut c2_req = FindRequest::for_paths(FindSubcommand::Symbol, "committed_c2_symbol", &paths);
    c2_req.worktree_root = Some(repo_root.clone());
    let c2_resp = find_with(&c2_req, &backend, &extractor).unwrap();
    let c2_items = c2_resp.envelope["data"]["results"].as_array().unwrap();
    assert_eq!(
        c2_items.len(),
        1,
        "clean committed HEAD ahead of index must be found via live diff scan: {}",
        c2_resp.envelope
    );
    assert_eq!(c2_items[0]["source"], "live");
    assert_eq!(c2_items[0]["path"], "src/new_committed_c2.rs");

    // 6. Symlink inside worktree pointing outside repo MUST NOT be read by live scan!
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside_secret, repo_root.join("src/link_escape.rs")).unwrap();
        let mut link_req = FindRequest::for_paths(
            FindSubcommand::Text,
            "OUTSIDE_SYMLINK_SECRET_MARKER_999",
            &paths,
        );
        link_req.worktree_root = Some(repo_root.clone());
        let link_resp = find_with(&link_req, &backend, &extractor).unwrap();
        assert!(
            link_resp.envelope["data"]["results"]
                .as_array()
                .unwrap()
                .is_empty(),
            "symlink outside repo must NEVER be scanned live: {}",
            link_resp.envelope
        );
    }

    // 7. Compact fallback MUST preserve staleness counts (`stale_count` / `meta_truncated`).
    let mut compact_req = FindRequest::for_paths(FindSubcommand::Files, "src/", &paths);
    compact_req.worktree_root = Some(repo_root.clone());
    compact_req.byte_budget = 260;
    let compact_resp = find_with(&compact_req, &backend, &extractor).unwrap();
    assert!(compact_resp.encoded_json.len() <= 260);
    if compact_resp.envelope.get("stale_paths").is_none() {
        assert_eq!(compact_resp.envelope["meta_truncated"], true);
        assert!(
            compact_resp.envelope["stale_count"].as_u64().unwrap_or(0) >= 1,
            "compact fallback must preserve stale_count: {}",
            compact_resp.envelope
        );
    }

    // 8. Corrupt overlay DB with pointer present MUST degrade cleanly to `index: "bad"` instead of returning Err.
    let ov_ptr_path = paths.repo_dir.join("CURRENT-space-broken");
    fs::write(
        &ov_ptr_path,
        serde_json::json!({
            "schema_version": wefton_code_index::schema::SCHEMA_VERSION,
            "grammar_version": "contract:1",
            "repo_id": "repo-r3",
            "kind": "overlay",
            "space_id": "space-broken",
            "commit": "0000000000000000000000000000000000000001",
            "base_commit": "0000000000000000000000000000000000000002",
            "filename": "space-space-broken-0000000000000000000000000000000000000001.db",
            "published_at_ms": 25000
        })
        .to_string(),
    )
    .unwrap();
    let mut ov_req = FindRequest::for_paths(FindSubcommand::Files, "src/", &paths);
    ov_req.space_id = Some("space-broken".into());
    ov_req.worktree_root = Some(repo_root);
    let ov_resp = find_with(&ov_req, &backend, &extractor)
        .expect("corrupt/missing overlay DB must degrade to index=bad instead of failing");
    assert_eq!(ov_resp.envelope["index"], "bad");
}

#[test]
fn path_prefix_narrows_text_files_and_callers() {
    let scratch = ScratchDir::new("ci09-path-narrows");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);
    write_file(
        &repo_root,
        "src/keep.rs",
        b"pub fn path_needle() -> u32 { 1 }\npub fn caller_in_keep() -> u32 {\ncall(path_needle)\n1\n}\n",
    );
    write_file(
        &repo_root,
        "src/drop.rs",
        b"pub fn caller_in_drop() -> u32 {\ncall(path_needle)\n1\n}\n",
    );
    let commit = commit_all(&repo_root, "path base");
    let backend = Fts5TrigramBackend::default();
    let extractor = ContractExtractor;
    let mut hook = NoopPublishHook;
    build_base_index_with(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-c9-path".into(),
            repo_root: repo_root.clone(),
            rev: commit,
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(31_000),
        },
        &backend,
        &extractor,
        &mut hook,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build base");
    let paths = RepoIndexPaths::new(&data_dir, "repo-c9-path").unwrap();

    // Unfiltered hits both files; `--path src/keep.rs` keeps only keep.rs.
    let cases: &[(FindSubcommand, &str)] = &[
        (FindSubcommand::Text, "path_needle"),
        (FindSubcommand::Callers, "path_needle"),
    ];
    for &(sub, q) in cases {
        let mut req = FindRequest::for_paths(sub, q, &paths);
        req.worktree_root = Some(repo_root.clone());
        let resp = find_with(&req, &backend, &extractor).unwrap();
        let rows = resp.envelope["data"]["results"].as_array().unwrap();
        let unfiltered: BTreeSet<&str> = rows.iter().map(|r| r["path"].as_str().unwrap()).collect();
        assert!(
            unfiltered.contains("src/keep.rs") && unfiltered.contains("src/drop.rs"),
            "{sub:?} unfiltered must hit both files: {unfiltered:?}"
        );
        req.path_prefix = Some("src/keep.rs".to_owned());
        let resp = find_with(&req, &backend, &extractor).unwrap();
        let rows = resp.envelope["data"]["results"].as_array().unwrap();
        assert!(!rows.is_empty(), "{sub:?} filtered must keep keep.rs");
        for row in rows {
            assert_eq!(row["path"].as_str().unwrap(), "src/keep.rs", "{sub:?}");
        }
    }

    // Files lists by name: the prefix narrows the listing, a miss empties it.
    let mut req = FindRequest::for_paths(FindSubcommand::Files, "", &paths);
    req.worktree_root = Some(repo_root.clone());
    let resp = find_with(&req, &backend, &extractor).unwrap();
    assert_eq!(
        resp.envelope["data"]["results"].as_array().unwrap().len(),
        2
    );
    req.path_prefix = Some("src/keep.rs".to_owned());
    let resp = find_with(&req, &backend, &extractor).unwrap();
    let rows = resp.envelope["data"]["results"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["path"].as_str().unwrap(), "src/keep.rs");
    req.path_prefix = Some("src/nope/".to_owned());
    let resp = find_with(&req, &backend, &extractor).unwrap();
    assert!(
        resp.envelope["data"]["results"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn find_query_uses_a_kept_index_despite_another_writers_temp() {
    use sha2::{Digest, Sha256};
    let scratch = ScratchDir::new("kept-collision");
    let data_dir = scratch.path.join("data");
    let repo = scratch.path.join("repo");
    init_git_repo(&repo);
    write_file(&repo, "src/demo.rs", b"pub fn present() {}\n");
    let commit = commit_all(&repo, "base");
    let backend = Fts5TrigramBackend::default();
    let extractor = ContractExtractor;
    build_base_index_with(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-cache".into(),
            repo_root: repo.clone(),
            rev: commit,
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(30_000),
        },
        &backend,
        &extractor,
        &mut NoopPublishHook,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .unwrap();
    let paths = RepoIndexPaths::new(&data_dir, "repo-cache").unwrap();
    let key: String = Sha256::digest(repo.as_os_str().as_encoded_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect();
    let busy = paths
        .repo_dir
        .join(format!("status-{key}.{}.tmp", std::process::id()));
    fs::create_dir(&busy).unwrap();
    let mut request = FindRequest::for_paths(FindSubcommand::Files, "demo.rs", &paths);
    request.worktree_root = Some(repo);
    let result = find_with(&request, &backend, &extractor).unwrap();
    assert_envelope_schema(&result.envelope);
    assert!(
        paths.repo_dir.join(format!("status-{key}.index")).is_file(),
        "the find query should keep a copy despite the other temp"
    );
    assert!(busy.is_dir());
}
