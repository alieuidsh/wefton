//! ACCEPTANCE: text_equiv: 200 literals + 50 regexes == plain scan, zero file text in DB.
//! short literals & no-trigram regex fallback, mutated worktree stale-snippet guard, metrics file)

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::{Rng, SeedableRng};
use regex::Regex;
use rusqlite::Connection;
use wefton_code_index::builder::{BaseBuildRequest, build_base_index};
use wefton_code_index::exclusions::ExclusionConfig;
use wefton_code_index::generations::{GenerationReader, RepoIndexPaths};
use wefton_code_index::text_layer::{
    ContentSource, Fts5TrigramBackend, TextIndexBackend, search_literal, search_regex,
};

use crate::support::{ScratchDir, commit_all, init_git_repo, write_file};

fn build_fixture_corpus(repo: &Path) -> Vec<(String, String)> {
    let mut files = Vec::new();
    let templates: &[(&str, &str)] = &[
        (
            "src/alpha_engine.rs",
            "pub fn computeAlphaScore(delta_val: u64) -> u64 {\n\
             let HTTPServerPort = 8080;\n\
             let needle_unique_alpha = delta_val + HTTPServerPort;\n\
             // short token xy and z\n\
             needle_unique_alpha * 2\n\
             }\n",
        ),
        (
            "src/beta_router.rs",
            "pub struct BetaRouterV2 {\n\
             pub retry_limit: usize,\n\
             pub route_tag: &'static str,\n\
             }\n\
             pub fn dispatchBeta(r: &BetaRouterV2) -> bool {\n\
             r.retry_limit > 0 && r.route_tag.contains(\"canary-42\")\n\
             }\n",
        ),
        (
            "src/gamma_parser.py",
            "def parse_gamma_packet(payload_bytes):\n\
             header_magic = 'GAMMA_HDR_99'\n\
             if header_magic in payload_bytes:\n\
             return {'status': 'ok', 'xy': 1}\n\
             return None\n",
        ),
        (
            "src/delta_store.ts",
            "export class DeltaCacheStore {\n\
             private maxEntries = 512;\n\
             lookupKey(cacheKey: string): string | undefined {\n\
             return cacheKey.startsWith('delta::') ? cacheKey : undefined;\n\
             }\n\
             }\n",
        ),
        (
            "src/epsilon_math.go",
            "package mathutil\n\
             func AccumulateSum(vals []int) int {\n\
             total := 0\n\
             for _, v := range vals {\n\
             total += v\n\
             }\n\
             return total\n\
             }\n",
        ),
    ];

    for (path, body) in templates {
        write_file(repo, path, body.as_bytes());
        files.push(((*path).to_owned(), (*body).to_owned()));
    }
    for i in 0..25usize {
        let path = format!("src/module_{i:02}.rs");
        let body = format!(
            "// Generated fixture module {i}\n\
             pub const MOD_{i}_TOKEN: &str = \"token_{i:02}_marker\";\n\
             pub fn workerStep{i}(input_val: i32) -> i32 {{\n\
                 let local_{i} = input_val + {i};\n\
                 let special = \"ab_{i}_cd\";\n\
                 if special.len() > 2 {{ local_{i} }} else {{ 0 }}\n\
             }}\n"
        );
        // Note: avoid header "Generated" marker so these are indexed at full I1!
        let body = body.replace("Generated", "Fixture");
        write_file(repo, &path, body.as_bytes());
        files.push((path, body));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

fn plain_scan_literal(files: &[(String, String)], literal: &str) -> BTreeSet<(String, u32)> {
    let mut hits = BTreeSet::new();
    for (path, body) in files {
        for (idx, line) in body.lines().enumerate() {
            if line.contains(literal) {
                hits.insert((path.clone(), (idx + 1) as u32));
            }
        }
    }
    hits
}

fn plain_scan_regex(files: &[(String, String)], pattern: &str) -> BTreeSet<(String, u32)> {
    let re = Regex::new(pattern).unwrap();
    let mut hits = BTreeSet::new();
    for (path, body) in files {
        for (idx, line) in body.lines().enumerate() {
            if re.is_match(line) {
                hits.insert((path.clone(), (idx + 1) as u32));
            }
        }
    }
    hits
}

#[test]
fn text_equiv_200_literals_and_50_regexes_zero_drift_and_no_stored_text() {
    let scratch = ScratchDir::new("ci04-text-equiv");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);
    let corpus = build_fixture_corpus(&repo_root);
    let commit = commit_all(&repo_root, "fixture corpus");

    let req = BaseBuildRequest {
        data_dir: data_dir.clone(),
        repo_id: "repo-text".into(),
        repo_root: repo_root.clone(),
        rev: commit.clone(),
        exclusions: ExclusionConfig::default(),
        published_at_ms: Some(2_000_000),
    };
    let report = build_base_index(&req, &wefton_foundation::git_repo::GitRepo::wefton_made())
        .expect("build base index");
    assert_eq!(report.indexed_files as usize, corpus.len());

    let paths = RepoIndexPaths::new(&data_dir, "repo-text").unwrap();
    let opened = GenerationReader::open_base(&paths).expect("open base index");
    let backend = Fts5TrigramBackend::default();
    let source = ContentSource::VerifiedWorktree {
        worktree_root: &repo_root,
    };

    // Generate 200 deterministic literals (mix of short 1-2 char, exact 3+ char, punctuated, case-sensitive, and absent).
    let mut rng = ChaCha8Rng::seed_from_u64(0xC104_2026_1218);
    let mut literals: Vec<String> = vec![
        "z".into(),
        "xy".into(),
        "->".into(),
        "==".into(),
        "pub fn".into(),
        "HTTPServerPort".into(),
        "httpserverport".into(),
        "GAMMA_HDR_99".into(),
        "delta::".into(),
        "canary-42".into(),
        "nonexistent_xyz_needle".into(),
        "AccumulateSum".into(),
    ];
    while literals.len() < 200 {
        let (ref _path, ref body) = corpus[(rng.next_u64() as usize) % corpus.len()];
        let lines: Vec<&str> = body.lines().collect();
        let line = lines[(rng.next_u64() as usize) % lines.len()];
        if line.is_empty() {
            continue;
        }
        let max_len = line.len().min(18);
        let len = 1 + ((rng.next_u64() as usize) % max_len);
        let start = (rng.next_u64() as usize) % (line.len() - len + 1);
        if line.is_char_boundary(start) && line.is_char_boundary(start + len) {
            literals.push(line[start..start + len].to_owned());
        }
    }

    for (idx, lit) in literals.iter().enumerate() {
        let expected = plain_scan_literal(&corpus, lit);
        let actual_out = search_literal(
            &backend,
            &opened.conn,
            lit,
            &source,
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
        )
        .expect("literal query");
        let actual: BTreeSet<(String, u32)> = actual_out
            .matches
            .iter()
            .map(|m| (m.path.clone(), m.line))
            .collect();
        assert_eq!(
            actual,
            expected,
            "literal #{idx} {lit:?} drifted: missing={:?} extra={:?}",
            expected.difference(&actual).collect::<Vec<_>>(),
            actual.difference(&expected).collect::<Vec<_>>()
        );
    }

    // 50 regexes including short / no-trigram regexes (fallback scan) and trigram-prefiltered regexes.
    let mut regexes: Vec<String> = vec![
        "a|b".into(),
        "\\d+".into(),
        "^pub\\s+fn\\s+\\w+".into(),
        "(?i)httpserverport".into(),
        "token_[0-9]{2}_marker".into(),
        "workerStep[0-9]+\\(input_val".into(),
        "canary-[0-9]+|GAMMA_HDR_[0-9]+".into(),
        "xy|retry_limit".into(),
        "delta::|AccumulateSum".into(),
        "^[a-z]{2}$".into(),
        "\\breturn\\b".into(),
        "local_(0|1|2)\\s*=".into(),
        "ab_[0-9]+_cd".into(),
        "\\{.*\\}".into(),
        "private\\s+maxEntries".into(),
    ];
    for i in 0..35usize {
        regexes.push(format!("(MOD_{i}_TOKEN|workerStep{i}|missing_{i})"));
    }
    assert_eq!(regexes.len(), 50);

    let mut prefiltered_regex_count = 0usize;
    let mut fallback_regex_count = 0usize;
    for (idx, pat) in regexes.iter().enumerate() {
        let expected = plain_scan_regex(&corpus, pat);
        let actual_out = search_regex(
            &backend,
            &opened.conn,
            pat,
            &source,
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
        )
        .expect("regex query");
        if actual_out.used_prefilter {
            prefiltered_regex_count += 1;
        } else {
            fallback_regex_count += 1;
        }
        let actual: BTreeSet<(String, u32)> = actual_out
            .matches
            .iter()
            .map(|m| (m.path.clone(), m.line))
            .collect();
        assert_eq!(
            actual,
            expected,
            "regex #{idx} {pat:?} drifted: missing={:?} extra={:?}",
            expected.difference(&actual).collect::<Vec<_>>(),
            actual.difference(&expected).collect::<Vec<_>>()
        );
    }
    assert!(
        prefiltered_regex_count > 0,
        "must exercise trigram prefilter"
    );
    assert!(fallback_regex_count > 0, "must exercise fallback scan");

    // Verify identifier splitting index (`HTTPServerPort` -> `http`, `server`, `port`).
    let ident_hits = backend
        .search_ident_tokens(&opened.conn, "http server", 10)
        .expect("ident search");
    assert!(
        ident_hits.iter().any(|(p, _)| p == "src/alpha_engine.rs"),
        "expected camelCase/acronym ident hit: {ident_hits:?}"
    );

    // Assert NO file text is recoverable from any column of the published DB.
    assert_no_file_text_in_db_columns(
        &opened.conn,
        "needle_unique_alpha = delta_val + HTTPServerPort",
    );

    // Mutate worktree separately and verify stale snippets are NEVER attributed to the indexed commit!
    write_file(
        &repo_root,
        "src/alpha_engine.rs",
        b"pub fn computeAlphaScore() { /* MUTATED_UNCOMMITTED_TEXT_999 */ }\n",
    );
    let after_mutate = search_literal(
        &backend,
        &opened.conn,
        "needle_unique_alpha",
        &source,
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("query after worktree mutation");
    assert!(
        after_mutate.matches.is_empty(),
        "mutated worktree file must not attribute stale snippet to indexed commit"
    );
    assert!(
        after_mutate
            .stale_paths
            .contains(&"src/alpha_engine.rs".to_owned()),
        "mutated path must be flagged stale: {:?}",
        after_mutate.stale_paths
    );
    // And GitObjects mode still answers cleanly from the indexed commit!
    let from_git = search_literal(
        &backend,
        &opened.conn,
        "needle_unique_alpha",
        &ContentSource::GitObjects {
            repo_root: &repo_root,
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("query via git objects");
    assert!(!from_git.matches.is_empty());

    // Write measured index size vs indexed text metrics to target dir (not committed).
    let ratio = if report.indexed_text_bytes > 0 {
        report.db_size_bytes as f64 / report.indexed_text_bytes as f64
    } else {
        0.0
    };
    let metrics_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/code-index-ci04-metrics.json");
    if let Some(parent) = metrics_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(
        &metrics_path,
        serde_json::json!({
            "indexed_files": report.indexed_files,
            "indexed_text_bytes": report.indexed_text_bytes,
            "db_size_bytes": report.db_size_bytes,
            "size_to_text_ratio": ratio,
            "literals_tested": literals.len(),
            "regexes_tested": regexes.len(),
            "prefiltered_regexes": prefiltered_regex_count,
            "fallback_regexes": fallback_regex_count,
        })
        .to_string(),
    );
    eprintln!(
        "CI-04 text_equiv: files={} text_bytes={} db_bytes={} ratio={ratio:.2}x prefiltered_re={} fallback_re={}",
        report.indexed_files,
        report.indexed_text_bytes,
        report.db_size_bytes,
        prefiltered_regex_count,
        fallback_regex_count
    );
}

fn assert_no_file_text_in_db_columns(conn: &Connection, full_line_needle: &str) {
    // Contentless FTS5 `trigrams.body` must return NULL for every row.
    let mut trig_stmt = conn.prepare("SELECT body FROM trigrams").unwrap();
    let trig_vals: Vec<Option<String>> = trig_stmt
        .query_map([], |r| r.get::<_, Option<String>>(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert!(
        trig_vals.iter().all(|v| v.is_none()),
        "contentless FTS5 trigrams must store NULL in body column: {trig_vals:?}"
    );

    for table in [
        "meta", "files", "symbols", "refs", "edges", "idents", "vectors",
    ] {
        let mut stmt = conn.prepare(&format!("SELECT * FROM {table}")).unwrap();
        let col_count = stmt.column_count();
        let mut rows = stmt.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            for i in 0..col_count {
                if let Ok(text) = row.get::<_, String>(i) {
                    assert!(
                        !text.contains(full_line_needle),
                        "recovered file text in {table} col {i}: {text}"
                    );
                }
            }
        }
    }
}

#[test]
fn regex_prefilter_literal_repetitions_have_zero_false_negatives() {
    let scratch = ScratchDir::new("ci04-regex-rep");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);
    write_file(
        &repo_root,
        "src/rep.txt",
        b"abccdef\nxaaay\nxaay\nFOOOBAR\nabababc\nabbbbcd\n",
    );
    let commit = commit_all(&repo_root, "repetition fixture");
    build_base_index(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-rep".into(),
            repo_root: repo_root.clone(),
            rev: commit,
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(1_500_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build rep index");

    let paths = RepoIndexPaths::new(&data_dir, "repo-rep").unwrap();
    let opened = GenerationReader::open_base(&paths).unwrap();
    let backend = Fts5TrigramBackend::default();
    let source = ContentSource::GitObjects {
        repo_root: &repo_root,
    };

    for (pat, expected_line) in [
        ("abc+def", 1u32),
        ("xa+y", 2u32),
        ("xa{2}y", 3u32),
        ("abc{2}def", 1u32),
        ("(?i)fo+bar", 4u32),
        ("(ab)+c", 5u32),
        ("ab{2,4}cd", 6u32),
    ] {
        let out = search_regex(
            &backend,
            &opened.conn,
            pat,
            &source,
            &wefton_foundation::git_repo::GitRepo::wefton_made(),
        )
        .expect("regex search");
        assert!(
            out.matches
                .iter()
                .any(|m| m.path == "src/rep.txt" && m.line == expected_line),
            "regex {pat:?} missed line {expected_line}! got={:?} used_prefilter={}",
            out.matches,
            out.used_prefilter
        );
    }
}
