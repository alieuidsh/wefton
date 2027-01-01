//! ACCEPTANCE: gap notices (BadIndex/Degraded/ParseFailed) through direct queries:
//! a query over a broken, partial or parser-failed index says so with a next step.

use wefton_code_index::builder::{BaseBuildRequest, build_base_index};
use wefton_code_index::exclusions::ExclusionConfig;
use wefton_code_index::generations::RepoIndexPaths;
use wefton_code_index::query::{FindRequest, FindSubcommand};

use crate::support::{ScratchDir, commit_all, find, init_git_repo, write_file};

/// A healthy one-file base index; the query below is otherwise clean.
fn healthy_index(label: &str) -> (ScratchDir, RepoIndexPaths) {
    let scratch = ScratchDir::new(label);
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);
    write_file(
        &repo_root,
        "src/good.rs",
        b"pub fn healthy_fn() -> u32 { 1 }\n",
    );
    let rev = commit_all(&repo_root, "healthy base");
    build_base_index(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-gaps".into(),
            repo_root,
            rev,
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(40_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("healthy base");
    let paths = RepoIndexPaths::new(&data_dir, "repo-gaps").unwrap();
    (scratch, paths)
}

fn base_db(paths: &RepoIndexPaths) -> std::path::PathBuf {
    let dbs: Vec<_> = std::fs::read_dir(&paths.repo_dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("base-") && name.ends_with(".db"))
        })
        .collect();
    assert_eq!(dbs.len(), 1, "one base db: {dbs:?}");
    dbs.into_iter().next().unwrap()
}

fn callers(paths: &RepoIndexPaths) -> serde_json::Value {
    let request = FindRequest::for_paths(FindSubcommand::Callers, "healthy_fn", paths);
    find(&request).expect("query").envelope
}

/// A base index over the given files; the query below is otherwise clean.
fn index_files(label: &str, files: &[(&str, &str)]) -> (ScratchDir, RepoIndexPaths) {
    let scratch = ScratchDir::new(label);
    let data_dir = scratch.path.join("data");
    let repo_root = scratch.path.join("repo");
    init_git_repo(&repo_root);
    for (rel, text) in files {
        write_file(&repo_root, rel, text.as_bytes());
    }
    let rev = commit_all(&repo_root, "gaps base");
    build_base_index(
        &BaseBuildRequest {
            data_dir: data_dir.clone(),
            repo_id: "repo-gaps".into(),
            repo_root,
            rev,
            exclusions: ExclusionConfig::default(),
            published_at_ms: Some(40_000),
        },
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    )
    .expect("gaps base");
    let paths = RepoIndexPaths::new(&data_dir, "repo-gaps").unwrap();
    (scratch, paths)
}

#[test]
fn gaps_self_qualified_member_uses_the_local_type_import() {
    let (_scratch, paths) = index_files(
        "gaps-self-member",
        &[
            ("src/lib.rs", "mod chosen; mod other; mod user;"),
            (
                "src/chosen.rs",
                "pub struct Item; impl Item { pub fn build() {} }",
            ),
            (
                "src/other.rs",
                "pub struct Item; impl Item { pub fn build() {} }",
            ),
            (
                "src/user.rs",
                "use crate::chosen::Item;\npub fn caller() { self::Item::build(); }\n\
                 pub struct Outer;\nimpl Outer { pub fn method() { self::Item::build(); } }",
            ),
        ],
    );
    let conn = rusqlite::Connection::open(base_db(&paths)).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT s.path FROM edges e JOIN refs r ON r.ref_id = e.ref_id
         JOIN symbols s ON s.symbol_id = e.to_symbol_id
         WHERE r.name = 'self::Item::build' AND e.kind = 'call' LIMIT 3",
        )
        .unwrap();
    let hits = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(hits, ["src/chosen.rs", "src/chosen.rs"]);
}

#[test]
fn gaps_live_reexported_import_keeps_a_healthy_callers_answer_complete() {
    // `target_fn` lives in a submodule and is re-exported; the `use` of it
    // resolves through no edge, but the callers answer is still complete.
    let (_scratch, paths) = index_files(
        "gaps-live-import",
        &[
            ("src/sub/inner.rs", "pub fn target_fn() {}\n"),
            ("src/sub/mod.rs", "pub use inner::target_fn;\n"),
            (
                "src/user.rs",
                "use crate::sub::target_fn;\npub fn caller() {\n    target_fn();\n}\n",
            ),
        ],
    );
    let request = FindRequest::for_paths(FindSubcommand::Callers, "target_fn", &paths);
    let envelope = find(&request).expect("query").envelope;
    assert_eq!(envelope["partial"], false, "{envelope}");
    assert!(
        envelope
            .get("unresolved")
            .is_none_or(|unresolved| unresolved["count"] == 0),
        "{envelope}"
    );
}

#[test]
fn gaps_stdlib_imports_stay_out_of_unresolved_for_a_deleted_name() {
    let (_scratch, paths) = index_files(
        "gaps-stdlib-import",
        &[(
            "src/a.rs",
            "use std::fs::File;\nuse crate::gone::File;\npub fn f() {}\n",
        )],
    );
    let request = FindRequest::for_paths(FindSubcommand::Callers, "File", &paths);
    let envelope = find(&request).expect("query").envelope;
    assert_eq!(envelope["unresolved"]["count"], 1, "{envelope}");
    assert_eq!(
        envelope["unresolved"]["sites"],
        serde_json::json!(["src/a.rs:2 crate::gone::File"]),
        "{envelope}"
    );
}

#[test]
fn gaps_bad_index_says_to_rebuild() {
    let (_scratch, paths) = healthy_index("gaps-bad-index");
    std::fs::write(base_db(&paths), b"not a database at all").unwrap();
    let envelope = callers(&paths);
    assert_eq!(envelope["index"], "bad", "{envelope}");
    assert_eq!(envelope["partial"], true, "{envelope}");
    let notice = envelope["notice"].as_str().unwrap_or_default();
    assert!(notice.contains("force-full"), "{envelope}");
}

#[test]
fn gaps_degraded_index_says_so() {
    let (_scratch, paths) = healthy_index("gaps-degraded");
    let conn = rusqlite::Connection::open(base_db(&paths)).unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES ('degraded_reason', 'file_cap')",
        [],
    )
    .unwrap();
    drop(conn);
    let envelope = callers(&paths);
    assert_eq!(envelope["index"], "degraded", "{envelope}");
    assert_eq!(envelope["partial"], true, "{envelope}");
    let notice = envelope["notice"].as_str().unwrap_or_default();
    // Says what is missing and what to do about it.
    assert!(notice.contains("only the first files"), "{envelope}");
    assert!(notice.contains("git grep"), "{envelope}");
}

#[test]
fn gaps_parser_failed_says_to_use_text() {
    let (_scratch, paths) = healthy_index("gaps-parse-failed");
    let conn = rusqlite::Connection::open(base_db(&paths)).unwrap();
    let raw: String = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'skip_counts_json'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let mut counts: serde_json::Value = serde_json::from_str(&raw).unwrap();
    counts["parser_failed"] = serde_json::json!(1);
    conn.execute(
        "UPDATE meta SET value = ?1 WHERE key = 'skip_counts_json'",
        rusqlite::params![counts.to_string()],
    )
    .unwrap();
    drop(conn);
    let envelope = callers(&paths);
    assert_eq!(envelope["partial"], true, "{envelope}");
    let notice = envelope["notice"].as_str().unwrap_or_default();
    assert!(notice.contains("could not be parsed"), "{envelope}");
}
