//! ACCEPTANCE: `extract_fixtures` — production `TreeSitterExtractor` through.
//! `build_base_index` and `execute_find` across all 8 V1 languages (Rust, Python,
//! TypeScript/JavaScript, Go, Java, C, C++, C#):
//! - every compiled query validates cleanly,
//! - per-language definition recall >= 98% and exact+scoped precision >= 95%,
//! - all 9 closed `SymbolKind`s and all 4 `EdgeKind`s (`call`, `type_use`, `implementation`, `import`),
//! - >20 ambiguous name hits Rung 3 (`name`) strictly capped at 20,
//! - unsupported language file produces 0 I2 rows and `structure: unsupported_language`,
//! - identical rows across two independent builds (determinism),
//! - `find symbol/refs/callers/callees/impact/outline` return real structure results.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use wefton_code_index::builder::{BaseBuildRequest, build_base_index};
use wefton_code_index::exclusions::ExclusionConfig;
use wefton_code_index::generations::{GenerationReader, RepoIndexPaths};
use wefton_code_index::query::{FindRequest, FindSubcommand};
use wefton_code_index::structure::{EdgeKind, MAX_NAME_CANDIDATES, SymbolKind};
use wefton_code_index::ts_extractor::TreeSitterExtractor;

use crate::extract_fixtures_data::{LanguageFixture, all_language_fixtures};
use crate::support::{ScratchDir, commit_all, find, init_git_repo, write_file};

#[test]
fn all_v1_tree_sitter_queries_compile_cleanly() {
    TreeSitterExtractor::validate_all_queries().expect("every V1 language query must compile");
}

#[test]
fn extract_fixtures_8_languages_recall_precision_edges_cap_unsupported_and_determinism() {
    let mut metrics = serde_json::Map::new();
    let mut seen_symbol_kinds: BTreeSet<String> = BTreeSet::new();
    let mut seen_edge_kinds: BTreeSet<String> = BTreeSet::new();

    for fixture in all_language_fixtures() {
        let lang_metrics =
            verify_language_fixture(&fixture, &mut seen_symbol_kinds, &mut seen_edge_kinds);
        metrics.insert(fixture.language.to_owned(), lang_metrics);
    }

    // Verify all 9 closed symbol kinds and all 4 edge kinds were genuinely extracted across V1 languages.
    for kind in SymbolKind::ALL {
        assert!(
            seen_symbol_kinds.contains(kind.as_str()),
            "expected symbol kind {:?} across V1 fixtures; saw {seen_symbol_kinds:?}",
            kind.as_str()
        );
    }
    for ek in EdgeKind::ALL {
        assert!(
            seen_edge_kinds.contains(ek.as_str()),
            "expected edge kind {:?} across V1 fixtures; saw {seen_edge_kinds:?}",
            ek.as_str()
        );
    }

    // Verify >20 ambiguous name cap, unsupported_language handling, determinism, and find commands.
    verify_ambiguous_unsupported_determinism_and_find(&mut metrics);

    let metrics_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/code-index-ci03-metrics.json");
    if let Some(parent) = metrics_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(&metrics_path, Value::Object(metrics).to_string());
}

fn verify_language_fixture(
    fixture: &LanguageFixture,
    seen_symbol_kinds: &mut BTreeSet<String>,
    seen_edge_kinds: &mut BTreeSet<String>,
) -> Value {
    let scratch = ScratchDir::new(&format!("ci03-{}", fixture.language));
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);
    for &(path, body) in fixture.files {
        write_file(&repo_root, path, body.as_bytes());
    }
    let commit = commit_all(&repo_root, &format!("{} fixture", fixture.language));

    let report = build_base_index(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: format!("repo-{}", fixture.language),
            repo_root: repo_root.clone(),
            rev: commit,
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(50_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build base index");
    assert_eq!(report.structure_status, "extracted");

    let paths = RepoIndexPaths::new(&data_dir, &format!("repo-{}", fixture.language)).unwrap();
    let opened = GenerationReader::open_base(&paths).expect("open base");

    // Collect extracted symbols `(path, name, kind)`.
    let mut syms: BTreeSet<(String, String, String)> = BTreeSet::new();
    let mut stmt = opened
        .conn
        .prepare("SELECT path, name, kind FROM symbols")
        .unwrap();
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .unwrap();
    for row in rows {
        let (p, n, k) = row.unwrap();
        seen_symbol_kinds.insert(k.clone());
        syms.insert((p, n, k));
    }

    let mut def_hits = 0usize;
    let mut missing_defs = Vec::new();
    for exp in &fixture.expected_defs {
        let key = (
            exp.path.to_owned(),
            exp.name.to_owned(),
            exp.kind.as_str().to_owned(),
        );
        if syms.contains(&key) {
            def_hits += 1;
        } else {
            missing_defs.push(format!("{}:{} ({})", exp.path, exp.name, exp.kind.as_str()));
        }
    }
    let def_total = fixture.expected_defs.len();
    let def_recall = (def_hits as f64) * 100.0 / (def_total as f64);

    // Collect resolved edges `(ref_path, to_name, kind, rung)`.
    let mut resolved_edges: Vec<(String, String, String, String)> = Vec::new();
    let mut estmt = opened
        .conn
        .prepare(
            "SELECT r.path, s.name, e.kind, e.rung \
             FROM edges e JOIN refs r ON r.ref_id = e.ref_id JOIN symbols s ON s.symbol_id = e.to_symbol_id",
        )
        .unwrap();
    let erows = estmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })
        .unwrap();
    for row in erows {
        let (p, to_name, kind, rung) = row.unwrap();
        seen_edge_kinds.insert(kind.clone());
        resolved_edges.push((p, to_name, kind, rung));
    }

    let mut edge_hits = 0usize;
    let mut missing_edges = Vec::new();
    for exp in &fixture.expected_edges {
        let matched = resolved_edges.iter().any(|(p, to, k, rung)| {
            p == exp.from_path
                && to == exp.to_name
                && k == exp.kind.as_str()
                && matches!(rung.as_str(), "exact" | "scoped")
        });
        if matched {
            edge_hits += 1;
        } else {
            missing_edges.push(format!(
                "{} -> {} ({})",
                exp.from_path,
                exp.to_name,
                exp.kind.as_str()
            ));
        }
    }

    // Exact+scoped precision: every exact/scoped edge must point to a real target matching the ref's short name.
    let mut exact_scoped_total = 0usize;
    let mut exact_scoped_correct = 0usize;
    let mut pstmt = opened
        .conn
        .prepare(
            "SELECT r.name, s.name, e.rung \
             FROM edges e \
             JOIN refs r ON r.ref_id = e.ref_id \
             JOIN symbols s ON s.symbol_id = e.to_symbol_id \
             WHERE e.rung IN ('exact', 'scoped')",
        )
        .unwrap();
    let prows = pstmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .unwrap();
    for row in prows {
        let (rname, sname) = row.unwrap();
        exact_scoped_total += 1;
        let short = rname
            .replace('.', "::")
            .rsplit("::")
            .next()
            .unwrap_or(&rname)
            .to_owned();
        if short == sname || rname == sname {
            exact_scoped_correct += 1;
        }
    }
    let precision = if exact_scoped_total == 0 {
        0.0
    } else {
        (exact_scoped_correct as f64) * 100.0 / (exact_scoped_total as f64)
    };

    eprintln!(
        "CI-03 extract_fixtures [{}]: defs={}/{} ({:.1}%) expected_edges={}/{} exact_scoped_precision={}/{} ({:.1}%)",
        fixture.language,
        def_hits,
        def_total,
        def_recall,
        edge_hits,
        fixture.expected_edges.len(),
        exact_scoped_correct,
        exact_scoped_total,
        precision
    );

    assert!(
        def_recall >= 98.0,
        "[{}] definition recall {:.1}% < 98.0%; missing={missing_defs:?}; all_syms={syms:?}",
        fixture.language,
        def_recall
    );
    assert!(
        missing_edges.is_empty(),
        "[{}] expected exact/scoped edges missing: {missing_edges:?}; resolved={resolved_edges:?}",
        fixture.language
    );
    assert!(
        exact_scoped_total > 0 && precision >= 95.0,
        "[{}] exact+scoped precision {:.1}% < 95.0% ({exact_scoped_correct}/{exact_scoped_total})",
        fixture.language,
        precision
    );

    json!({
        "def_hits": def_hits,
        "def_total": def_total,
        "def_recall_pct": def_recall,
        "expected_edges_matched": edge_hits,
        "expected_edges_total": fixture.expected_edges.len(),
        "exact_scoped_correct": exact_scoped_correct,
        "exact_scoped_total": exact_scoped_total,
        "exact_scoped_precision_pct": precision,
        "total_symbols": syms.len(),
        "total_edges": resolved_edges.len(),
    })
}

fn verify_ambiguous_unsupported_determinism_and_find(metrics: &mut serde_json::Map<String, Value>) {
    let scratch = ScratchDir::new("ci03-ambig-det");
    let data1 = scratch.path.join("data1");
    let data2 = scratch.path.join("data2");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);

    // 25 ambiguous definitions of `ambiguous_hook` across 25 distinct packages -> Rung 3 (`name`) capped at 20.
    for i in 0..25usize {
        write_file(
            &repo_root,
            &format!("pkgs/m_{i:02}/lib.rs"),
            format!("pub fn ambiguous_hook() -> usize {{ {i} }}\n").as_bytes(),
        );
    }
    write_file(
        &repo_root,
        "src/leaf.rs",
        b"pub fn leaf_op() -> u32 { 42 }\n",
    );
    write_file(
        &repo_root,
        "src/mid.rs",
        b"use crate::leaf::leaf_op;\npub fn mid_op() -> u32 { leaf_op() }\n",
    );
    write_file(
        &repo_root,
        "src/top.rs",
        b"use crate::mid::mid_op;\npub fn top_op() -> u32 {\n    let _ = ambiguous_hook();\n    mid_op()\n}\n",
    );
    write_file(
        &repo_root,
        "notes/README.xyz",
        b"This is an unsupported language document.\n",
    );
    let commit = commit_all(&repo_root, "ambiguous + unsupported + determinism");

    let rep1 = build_base_index(
        &BaseBuildRequest {
            data_dir: data1.clone(),
            repo_id: "repo-det".into(),
            repo_root: repo_root.clone(),
            rev: commit.clone(),
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(60_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build 1");
    let rep2 = build_base_index(
        &BaseBuildRequest {
            data_dir: data2.clone(),
            repo_id: "repo-det".into(),
            repo_root: repo_root.clone(),
            rev: commit,
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(60_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build 2");

    let paths1 = RepoIndexPaths::new(&data1, "repo-det").unwrap();
    let paths2 = RepoIndexPaths::new(&data2, "repo-det").unwrap();
    let g1 = GenerationReader::open_base(&paths1).unwrap();
    let g2 = GenerationReader::open_base(&paths2).unwrap();

    // 1. Determinism: identical symbol, ref, and edge rows across two builds.
    let dump = |conn: &rusqlite::Connection, sql: &str| -> Vec<String> {
        let mut s = conn.prepare(sql).unwrap();
        s.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    let syms_sql = "SELECT path || '|' || name || '|' || qualified_name || '|' || kind || '|' || line FROM symbols ORDER BY symbol_id";
    let refs_sql =
        "SELECT path || '|' || name || '|' || kind || '|' || line FROM refs ORDER BY ref_id";
    let edges_sql = "SELECT s.name || '|' || e.kind || '|' || e.rung || '|' || e.confidence FROM edges e JOIN symbols s ON s.symbol_id=e.to_symbol_id ORDER BY e.edge_id";
    assert_eq!(
        dump(&g1.conn, syms_sql),
        dump(&g2.conn, syms_sql),
        "symbols must be deterministic"
    );
    assert_eq!(
        dump(&g1.conn, refs_sql),
        dump(&g2.conn, refs_sql),
        "refs must be deterministic"
    );
    assert_eq!(
        dump(&g1.conn, edges_sql),
        dump(&g2.conn, edges_sql),
        "edges must be deterministic"
    );
    assert_eq!(rep1.symbol_count, rep2.symbol_count);
    assert_eq!(rep1.edge_count, rep2.edge_count);

    // 2. Ambiguous name (>20 candidates) resolves on Rung 3 (`name`) strictly capped at 20.
    let ambig_rows: Vec<(String, String)> = {
        let mut s = g1
            .conn
            .prepare("SELECT rung, confidence FROM edges e JOIN symbols s ON s.symbol_id=e.to_symbol_id WHERE s.name = 'ambiguous_hook'")
            .unwrap();
        s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    assert_eq!(
        ambig_rows.len(),
        MAX_NAME_CANDIDATES,
        "ambiguous name with 25 defs must cap at 20 edges"
    );
    assert!(ambig_rows.iter().all(|(r, c)| r == "name" && c == "lead"));

    // 3. Unsupported file (`notes/README.xyz`) yields 0 I2 rows, layer = I1, language = NULL.
    let (unsup_layer, unsup_lang): (String, Option<String>) = g1
        .conn
        .query_row(
            "SELECT layer, language FROM files WHERE path = 'notes/README.xyz'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(unsup_layer, "I1");
    assert_eq!(unsup_lang, None);
    let unsup_syms: i64 = g1
        .conn
        .query_row(
            "SELECT COUNT(*) FROM symbols WHERE path = 'notes/README.xyz'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(unsup_syms, 0);

    // 4. Production `execute_find` returns real structure results for symbol/refs/callers/callees/impact/outline.
    let run_find = |sub: FindSubcommand, q: &str| {
        let mut req = FindRequest::for_paths(sub, q, &paths1);
        req.worktree_root = Some(repo_root.clone());
        find(&req).expect("execute_find")
    };

    let sym = run_find(FindSubcommand::Symbol, "leaf_op");
    assert_eq!(sym.envelope["structure"], "extracted");
    assert_eq!(sym.envelope["data"]["results"][0]["path"], "src/leaf.rs");
    assert_eq!(sym.envelope["data"]["results"][0]["kind"], "function");

    let refs = run_find(FindSubcommand::Refs, "leaf_op");
    let ref_kinds: BTreeSet<&str> = refs.envelope["data"]["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["kind"].as_str())
        .collect();
    assert!(
        ref_kinds.contains("call"),
        "refs must include call: {ref_kinds:?}"
    );
    assert!(
        ref_kinds.contains("import"),
        "refs must include import: {ref_kinds:?}"
    );

    let callers = run_find(FindSubcommand::Callers, "leaf_op");
    assert_eq!(callers.envelope["data"]["results"][0]["path"], "src/mid.rs");

    let callees = run_find(FindSubcommand::Callees, "mid_op");
    assert_eq!(
        callees.envelope["data"]["results"][0]["path"],
        "src/leaf.rs"
    );

    let impact = run_find(FindSubcommand::Impact, "leaf_op");
    let impact_paths: BTreeSet<&str> = impact.envelope["data"]["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["path"].as_str())
        .collect();
    assert!(
        impact_paths.contains("src/mid.rs"),
        "impact hop1: {impact_paths:?}"
    );
    assert!(
        impact_paths.contains("src/top.rs"),
        "impact hop2: {impact_paths:?}"
    );

    let outline = run_find(FindSubcommand::Outline, "src/top.rs");
    assert_eq!(outline.envelope["structure"], "extracted");
    assert_eq!(outline.envelope["data"]["results"][0]["kind"], "function");

    let unsup_outline = run_find(FindSubcommand::Outline, "notes/README.xyz");
    assert_eq!(unsup_outline.envelope["structure"], "unsupported_language");
    assert!(
        unsup_outline.envelope["data"]["results"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    metrics.insert(
        "ambiguous_name_cap".into(),
        json!({
            "definitions": 25,
            "emitted_edges": ambig_rows.len(),
            "rung": "name",
            "deterministic_verified": true,
        }),
    );
}
