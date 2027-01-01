//! ACCEPTANCE: never_indexed: tracked secrets, untracked .env, red-listed path.
//! exact 1 MiB vs >1 MiB, binary NUL in 8 KiB, lock file, generated/vendored I0-only,
//! user exclusion table, exact skip counters, zero leaked tokens in DB)

use std::fs;

use rusqlite::Connection;
use wefton_code_index::builder::{BaseBuildRequest, build_base_index, read_index_status};
use wefton_code_index::exclusions::{ExclusionConfig, MAX_INDEXED_FILE_BYTES};
use wefton_code_index::generations::{GenerationReader, RepoIndexPaths};

use crate::support::{ScratchDir, commit_all, init_git_repo, write_file};

fn needle_present_anywhere(
    db_path: &std::path::Path,
    conn: &Connection,
    needle: &str,
) -> Option<String> {
    let lower_needle = needle.to_ascii_lowercase();
    let raw = fs::read(db_path).expect("read published db bytes");
    let raw_lower = String::from_utf8_lossy(&raw).to_ascii_lowercase();
    if raw_lower.contains(&lower_needle) {
        return Some(format!("raw db bytes matched `{needle}`"));
    }
    for table in [
        "meta", "files", "symbols", "refs", "edges", "idents", "vectors",
    ] {
        let mut stmt = conn.prepare(&format!("SELECT * FROM {table}")).unwrap();
        let cols = stmt.column_count();
        let mut rows = stmt.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            for i in 0..cols {
                if let Ok(s) = row.get::<_, String>(i)
                    && s.to_ascii_lowercase().contains(&lower_needle)
                {
                    return Some(format!("table {table} col {i} matched `{needle}`"));
                }
            }
        }
    }
    // Check `idents` directly via the production identifier tokenizer (catches split lowercase tokens).
    let backend = wefton_code_index::text_layer::Fts5TrigramBackend::default();
    let ident_hits = wefton_code_index::text_layer::TextIndexBackend::search_ident_tokens(
        &backend, conn, needle, 5,
    )
    .unwrap();
    if !ident_hits.is_empty() {
        return Some(format!("idents token match for `{needle}`: {ident_hits:?}"));
    }
    // Check FTS5 `trigrams MATCH` directly for the needle's trigrams.
    if let Some(fts_query) = wefton_code_index::text_layer::literal_prefilter_query(needle) {
        let fts_hits: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM trigrams WHERE trigrams MATCH ?1",
                rusqlite::params![fts_query],
                |r| r.get(0),
            )
            .unwrap();
        if fts_hits > 0 {
            return Some(format!(
                "FTS5 trigrams MATCH `{fts_query}` hit {fts_hits} row(s) for `{needle}`"
            ));
        }
    }
    None
}

fn assert_absent_from_all_tables_and_bytes(
    db_path: &std::path::Path,
    conn: &Connection,
    needles: &[&str],
) {
    for needle in needles {
        if let Some(where_found) = needle_present_anywhere(db_path, conn, needle) {
            panic!("forbidden secret needle `{needle}` leaked: {where_found}");
        }
    }
}

#[test]
fn never_indexed_excludes_secrets_untracked_redlist_oversize_binary_locks_and_user_rules() {
    let scratch = ScratchDir::new("ci05-never-indexed");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);

    // 1. Clean normal source file (indexed I1).
    write_file(
        &repo_root,
        "src/clean.rs",
        b"pub fn clean_normal_symbol() -> u32 { 42 }\n",
    );
    // 2. Exact 1 MiB text file (allowed boundary: indexed I1).
    let exact_1mib = vec![b'a'; MAX_INDEXED_FILE_BYTES as usize];
    write_file(&repo_root, "src/exact_1mib.txt", &exact_1mib);
    // 3. Over-size 2 MiB file (skipped: too_large).
    let mut oversize = b"OVERSIZE_LEAK_TOKEN_777\n".to_vec();
    oversize.resize(2 * 1024 * 1024, b'x');
    write_file(&repo_root, "src/huge_2mib.txt", &oversize);
    // 4. Tracked secret-shaped files (*.key, credentials) -> skipped: secret_name.
    write_file(
        &repo_root,
        "certs/private.key",
        b"SECRET_KEY_MATERIAL_ALPHA_999\n",
    );
    write_file(
        &repo_root,
        "config/my_credentials.json",
        b"{\"token\":\"SECRET_CREDENTIAL_BETA_888\"}\n",
    );
    // 5. Tracked red-listed path (matches sandbox red-list `.ssh/config` or custom red path).
    write_file(
        &repo_root,
        "private/red_listed_vault.txt",
        b"REDLIST_SECRET_GAMMA_777\n",
    );
    // 6. Binary file with NUL inside first 8 KiB -> skipped: binary.
    write_file(
        &repo_root,
        "assets/blob.dat",
        b"BINARY_SECRET_DELTA_666\0\x01\x02\x03",
    );
    // 7. Lock file -> skipped: lock_file.
    write_file(
        &repo_root,
        "Cargo.lock",
        b"# LOCKFILE_MARKER_EPSILON_555\nversion = 4\n",
    );
    // 8. Vendored & generated files -> I0 only (in `files` with layer='I0', zero trigram/ident rows).
    write_file(
        &repo_root,
        "vendor/third_party_lib.rs",
        b"pub fn VENDOR_BODY_ZETA_444() {}\n",
    );
    write_file(
        &repo_root,
        "src/api.generated.rs",
        b"// Code generated by tool. DO NOT EDIT.\npub fn GENERATED_BODY_ETA_333() {}\n",
    );
    // 9. Future user-excluded file (indexed on build 1, excluded on build 2).
    write_file(
        &repo_root,
        "notes/internal_custom.secretlog",
        b"CUSTOM_PATTERN_THETA_222\n",
    );

    let commit = commit_all(&repo_root, "ci05 fixture");

    // 10. Untracked .env sitting in working tree (NEVER seen by git-object walk; MUST NOT increment skip counters!).
    write_file(
        &repo_root,
        ".env",
        b"UNTRACKED_ENV_SECRET_OMEGA_111=topsecret\n",
    );

    let excl = ExclusionConfig {
        data_dir: Some(data_dir.clone()),
        user_homes: Vec::new(),
        user_patterns: Vec::new(),
        extra_red_paths: vec!["private/red_listed_vault.txt".into()],
        ..Default::default()
    };
    let req1 = BaseBuildRequest {
        data_dir: data_dir.clone(),
        repo_id: "repo-ci05".into(),
        repo_root: repo_root.clone(),
        rev: commit.clone(),
        exclusions: excl.clone(),
        published_at_ms: Some(3_000_000),
    };
    let report1 = build_base_index(&req1, &wefton_foundation::git_repo::GitRepo::wefton_made())
        .expect("build 1");

    // Exact skip counters per reason for tracked git walk only (untracked .env NOT counted):
    assert_eq!(report1.skip_counts.too_large, 1, "huge_2mib.txt");
    assert_eq!(report1.skip_counts.binary, 1, "assets/blob.dat");
    assert_eq!(report1.skip_counts.lock_file, 1, "Cargo.lock");
    assert_eq!(
        report1.skip_counts.red_listed, 1,
        "private/red_listed_vault.txt must be counted as red_listed"
    );
    assert_eq!(
        report1.skip_counts.secret_name, 2,
        "certs/private.key and config/my_credentials.json must be counted as secret_name"
    );
    assert_eq!(report1.skip_counts.user_excluded, 0);
    assert_eq!(report1.skip_counts.i0_only_generated_or_vendored, 2);
    assert_eq!(report1.i0_only_files, 2);
    // Indexed files = clean.rs + exact_1mib.txt + internal_custom.secretlog + 2 I0-only = 5.
    assert_eq!(report1.indexed_files, 5);

    let paths = RepoIndexPaths::new(&data_dir, "repo-ci05").unwrap();
    let opened1 = GenerationReader::open_base(&paths).expect("open build 1");
    // Positive control: confirm `needle_present_anywhere` detects an indexed UPPERCASE token
    // (proving case-insensitive `idents` + FTS5 `trigrams` scanning is not case-blind).
    assert!(
        needle_present_anywhere(&opened1.db_path, &opened1.conn, "CLEAN_NORMAL_SYMBOL").is_some(),
        "positive control: leak scanner must detect indexed uppercase token via idents/trigrams"
    );
    assert_absent_from_all_tables_and_bytes(
        &opened1.db_path,
        &opened1.conn,
        &[
            "SECRET_KEY_MATERIAL_ALPHA_999",
            "SECRET_CREDENTIAL_BETA_888",
            "REDLIST_SECRET_GAMMA_777",
            "BINARY_SECRET_DELTA_666",
            "LOCKFILE_MARKER_EPSILON_555",
            "OVERSIZE_LEAK_TOKEN_777",
            "UNTRACKED_ENV_SECRET_OMEGA_111",
            "VENDOR_BODY_ZETA_444",
            "GENERATED_BODY_ETA_333",
        ],
    );

    // Verify I0-only files exist in `files` with layer='I0' and have ZERO ident rows.
    let i0_count: i64 = opened1
        .conn
        .query_row("SELECT COUNT(*) FROM files WHERE layer = 'I0'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(i0_count, 2);
    let i0_idents: i64 = opened1
        .conn
        .query_row(
            "SELECT COUNT(*) FROM idents JOIN files ON files.file_id = idents.file_id WHERE files.layer = 'I0'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(i0_idents, 0);

    // Status exposes the skip counters from `meta`.
    let status1 = read_index_status(&paths);
    assert_eq!(status1.state, "ready");
    assert_eq!(status1.skip_counts, report1.skip_counts);

    // Build 2: add user exclusion pattern `*.secretlog` -> excludes internal_custom.secretlog!
    let mut excl2 = excl;
    excl2.user_patterns.push("*.secretlog".into());
    let req2 = BaseBuildRequest {
        data_dir: data_dir.clone(),
        repo_id: "repo-ci05".into(),
        repo_root: repo_root.clone(),
        rev: commit,
        exclusions: excl2,
        published_at_ms: Some(3_005_000),
    };
    let report2 = build_base_index(&req2, &wefton_foundation::git_repo::GitRepo::wefton_made())
        .expect("build 2 with user pattern");
    assert_eq!(report2.skip_counts.user_excluded, 1);
    assert_eq!(report2.indexed_files, 4);

    let opened2 = GenerationReader::open_base(&paths).expect("open build 2");
    assert_absent_from_all_tables_and_bytes(
        &opened2.db_path,
        &opened2.conn,
        &["CUSTOM_PATTERN_THETA_222"],
    );
}

#[test]
fn never_indexed_sandbox_redlist_extension_env_descendants_and_utf8_generated_header() {
    let scratch = ScratchDir::new("ci05-redlist-shared");
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    fs::create_dir_all(&data_dir).unwrap();
    init_git_repo(&repo_root);

    // 1. User sandbox red-list extension `<data>/red-list.txt` using bare sandbox pattern (no D/F/B/E prefix).
    fs::write(
        data_dir.join("red-list.txt"),
        "# user sandbox red-list extension\n**/customer-report.txt\n",
    )
    .unwrap();

    // Clean indexed file with uppercase control token.
    write_file(
        &repo_root,
        "src/visible.rs",
        b"pub fn POSITIVE_CONTROL_UPPERCASE_999() -> u32 { 1 }\n",
    );
    // File matched by bare pattern in `<data>/red-list.txt`.
    write_file(
        &repo_root,
        "docs/customer-report.txt",
        b"CUSTOMER_REPORT_SECRET_TOKEN_101\n",
    );
    // Descendant inside built-in `.vercel` directory in `HOST_RED_LIST_CATALOGUE`.
    write_file(
        &repo_root,
        ".vercel/project.json",
        b"VERCEL_DESCENDANT_SECRET_202\n",
    );
    // Generated file with `// @generated` + padding + 3-byte UTF-8 char starting at byte offset 511.
    let mut gen_bytes = b"// @generated header\n".to_vec();
    gen_bytes.resize(511, b'a');
    gen_bytes.extend_from_slice("中".as_bytes());
    gen_bytes.extend_from_slice(b"\npub fn GENERATED_UTF8_BOUNDARY_303() {}\n");
    write_file(&repo_root, "src/utf8_gen.rs", &gen_bytes);

    let commit = commit_all(&repo_root, "redlist extension and utf8 generated");

    let report = build_base_index(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-redlist".into(),
            repo_root: repo_root.clone(),
            rev: commit,
            exclusions: ExclusionConfig {
                data_dir: Some(data_dir.clone()),
                ..Default::default()
            },
            published_at_ms: Some(3_100_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("build with red-list.txt");

    assert_eq!(
        report.skip_counts.red_listed, 2,
        "both docs/customer-report.txt and .vercel/project.json must be red_listed: {:?}",
        report.skip_counts
    );
    assert_eq!(
        report.skip_counts.i0_only_generated_or_vendored, 1,
        "utf8_gen.rs must be classified I0-only despite 3-byte UTF-8 char at byte 511: {:?}",
        report.skip_counts
    );

    let paths = RepoIndexPaths::new(&data_dir, "repo-redlist").unwrap();
    let opened = GenerationReader::open_base(&paths).expect("open redlist db");
    assert!(
        needle_present_anywhere(
            &opened.db_path,
            &opened.conn,
            "POSITIVE_CONTROL_UPPERCASE_999"
        )
        .is_some(),
        "positive control must detect indexed uppercase token"
    );
    assert_absent_from_all_tables_and_bytes(
        &opened.db_path,
        &opened.conn,
        &[
            "CUSTOMER_REPORT_SECRET_TOKEN_101",
            "VERCEL_DESCENDANT_SECRET_202",
            "GENERATED_UTF8_BOUNDARY_303",
        ],
    );

    // Env-expanded built-in rule (`F $AWS_CONFIG_FILE`) must exclude matching repo path!
    let custom_aws = repo_root.join("src/custom-aws-config.txt");
    let env_map = std::collections::BTreeMap::from([(
        "AWS_CONFIG_FILE".to_owned(),
        custom_aws.to_string_lossy().replace('\\', "/"),
    )]);
    let env_engine = wefton_code_index::exclusions::ExclusionEngine::compile_with_env(
        &ExclusionConfig {
            data_dir: Some(data_dir.clone()),
            ..Default::default()
        },
        Some(&env_map),
    )
    .expect("compile env engine");
    assert_eq!(
        env_engine.classify_metadata(&repo_root, "src/custom-aws-config.txt", true, 32),
        Some(wefton_code_index::exclusions::SkipReason::RedListed),
        "AWS_CONFIG_FILE env rule must exclude matching path as RedListed"
    );

    // Invalid `<data>/red-list.txt` must fail closed!
    let bad_data = scratch.path.join("bad-data");
    fs::create_dir_all(&bad_data).unwrap();
    fs::write(bad_data.join("red-list.txt"), "@bad-prefix/forbidden\n").unwrap();
    assert!(
        wefton_code_index::exclusions::ExclusionEngine::compile(&ExclusionConfig {
            data_dir: Some(bad_data),
            ..Default::default()
        })
        .is_err(),
        "invalid red-list.txt must fail closed"
    );
}
