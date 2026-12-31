//! ACCEPTANCE:
use crate::udb5_hybrid_acceptance::hold_cache_counter;
use std::path::Path;
use wefton::library_command::{keyword_backend, run_with_embedder};
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::JsonValue;
use wefton_library::embed::Embedder;
use wefton_library::keyword::KeywordBackend;
use wefton_state_ports::store::{InsertRecord, StorePort};

fn cli(data: &Path, cwd: &Path, args: &[&str]) -> (bool, serde_json::Value) {
    let output = crate::harness::ext::wefton_command()
        .current_dir(cwd)
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0")
        .env("HOME", cwd)
        .env("WEFTON_DATA_DIR", data)
        .args(args)
        .output()
        .unwrap();
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (output.status.success(), value)
}

fn ctx(data: &Path, project: Option<&str>) -> GlobalContext {
    GlobalContext {
        data_dir: data.to_path_buf(),
        data_source: "test".into(),
        actor: None,
        project: project.map(str::to_owned),
        json_output: true,
        platform: std::env::consts::OS.into(),
    }
}

fn inproc(
    data: &Path,
    project: Option<&str>,
    args: &[&str],
    embedder: Option<&dyn Embedder>,
) -> (bool, serde_json::Value) {
    let argv: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    let mut out = Vec::new();
    let code = run_with_embedder(&argv, &ctx(data, project), embedder, &mut out).unwrap();
    let value: serde_json::Value = serde_json::from_slice(&out).unwrap();
    (code == wefton_cli::cli_output::ExitCode::Success, value)
}

#[test]
fn udb5_scope_all_reads_all_projects_on_the_host_cli() {
    let _serial = hold_cache_counter();
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let store =
        wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
            dir: data.clone(),
            lock_timeout: std::time::Duration::from_secs(2),
            max_cache_bytes: 0,
        });
    store
        .insert(
            "projects",
            &InsertRecord {
                id: "p1".into(),
                fields: [(
                    "repo".into(),
                    JsonValue::String(tmp.path().to_string_lossy().into_owned()),
                )]
                .into(),
            },
        )
        .unwrap();

    let global_root = tmp.path().join("g");
    let proj_root = tmp.path().join("p");
    std::fs::create_dir(&global_root).unwrap();
    std::fs::create_dir(&proj_root).unwrap();
    std::fs::write(global_root.join("g.md"), "# G\nglobal note\n").unwrap();
    std::fs::write(proj_root.join("p.md"), "# P\nproject note\n").unwrap();

    let (ok, _) = cli(
        &data,
        tmp.path(),
        &[
            "library",
            "add",
            "--root",
            global_root.to_str().unwrap(),
            "--id",
            "glob",
            "--scope",
            "global",
        ],
    );
    assert!(ok);
    let (ok, _) = cli(
        &data,
        tmp.path(),
        &[
            "library",
            "add",
            "--root",
            proj_root.to_str().unwrap(),
            "--id",
            "proglib",
            "--scope",
            "project:p1",
        ],
    );
    assert!(ok);
    let (ok, _) = cli(
        &data,
        tmp.path(),
        &["library", "index", "glob", "--no-embed"],
    );
    assert!(ok);
    let (ok, _) = cli(
        &data,
        tmp.path(),
        &["library", "index", "proglib", "--no-embed"],
    );
    assert!(ok);

    // Scope `all` on the host CLI is the controlling-leader/human scope:
    // it reads every project. Launched agents can
    // never select it -- the agent interface refuses it before the
    // engine is reached (see agent_interface_acceptance).
    let (ok, denied) = inproc(
        &data,
        None,
        &[
            "library",
            "find",
            "--query",
            "project",
            "--mode",
            "keyword",
            "--scope",
            "all",
            "--library",
            "proglib",
        ],
        None,
    );
    assert!(ok, "{denied}");
    assert_eq!(denied["hits"].as_array().unwrap().len(), 1, "{denied}");

    // Carrying the owning project authorizes the same explicit read.
    let (ok, allowed) = inproc(
        &data,
        Some("p1"),
        &[
            "library",
            "find",
            "--query",
            "project",
            "--mode",
            "keyword",
            "--scope",
            "all",
            "--library",
            "proglib",
        ],
        None,
    );
    assert!(ok, "{allowed}");
    assert_eq!(allowed["hits"].as_array().unwrap().len(), 1, "{allowed}");

    // Unscoped `all` listing on the host sees every project's library.
    let (ok, listed) = inproc(
        &data,
        None,
        &[
            "library", "find", "--query", "note", "--mode", "keyword", "--scope", "all",
        ],
        None,
    );
    assert!(ok, "{listed}");
    let ids: Vec<&str> = listed["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["glob", "proglib"], "{listed}");

    // And an explicit global-scope read of a project library is refused.
    let (ok, scoped) = inproc(
        &data,
        Some("p1"),
        &[
            "library",
            "find",
            "--query",
            "project",
            "--mode",
            "keyword",
            "--scope",
            "global",
            "--library",
            "proglib",
        ],
        None,
    );
    assert!(!ok, "{scoped}");
    assert_eq!(scoped["error"]["code"], "Forbidden", "{scoped}");
}

#[test]
fn udb5_legacy_db_without_fts_table_still_finds_via_like_fallback() {
    let _serial = hold_cache_counter();
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let root = tmp.path().join("docs");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("note.md"), "# Note\nplaceholder\n").unwrap();

    let (ok, _) = cli(
        &data,
        tmp.path(),
        &[
            "library",
            "add",
            "--root",
            root.to_str().unwrap(),
            "--id",
            "legacy",
        ],
    );
    assert!(ok);

    // Simulate a pre-FTS library database: chunks exist, `chunks_fts` was
    // never built, and the read-only find contract cannot build it.
    let db_path = data.join("libraries").join("legacy").join("library.db");
    std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE files(path TEXT PRIMARY KEY, content_hash TEXT NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL); \
             CREATE TABLE chunks(id INTEGER PRIMARY KEY, path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE, ord INTEGER NOT NULL, heading_path TEXT NOT NULL, line_start INTEGER NOT NULL, line_end INTEGER NOT NULL, content_hash TEXT NOT NULL, text TEXT NOT NULL, meta TEXT NOT NULL DEFAULT '{}');",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO files(path, content_hash, size, mtime_ns) VALUES('old.md', 'h', 10, 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO chunks(id, path, ord, heading_path, line_start, line_end, content_hash, text) VALUES(1, 'old.md', 0, 'Old', 1, 2, 'c', 'Jadeumbrella legacy passage')",
            [],
        )
        .unwrap();
    }

    let (ok, res) = inproc(
        &data,
        None,
        &[
            "library",
            "find",
            "--query",
            "Jadeumbrella",
            "--mode",
            "keyword",
        ],
        None,
    );
    assert!(ok, "{res}");
    let hits = res["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1, "{res}");
    assert_eq!(hits[0]["path"], "old.md", "{res}");
    assert_eq!(
        res["libraries"][0]["keyword_fallback"], "fts5_unindexed",
        "{res}"
    );
}

#[test]
fn udb5_tantivy_stale_index_falls_back_to_fts_with_marker() {
    let _serial = hold_cache_counter();
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let root = tmp.path().join("docs");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("a.md"), "# A\nrustsymbol alpha\n").unwrap();
    std::fs::write(root.join("b.md"), "# B\nrustsymbol beta\n").unwrap();

    // Index with the Tantivy backend selected so the completeness marker and
    // the segment files are written.
    std::fs::create_dir_all(data.join("config")).unwrap();
    std::fs::write(
        data.join("config").join("find.json"),
        r#"{"keyword_backend": "tantivy"}"#,
    )
    .unwrap();
    let (ok, _) = cli(
        &data,
        tmp.path(),
        &[
            "library",
            "add",
            "--root",
            root.to_str().unwrap(),
            "--id",
            "stale",
        ],
    );
    assert!(ok);
    let (ok, idx) = cli(
        &data,
        tmp.path(),
        &["library", "index", "stale", "--no-embed"],
    );
    assert!(ok, "{idx}");
    assert_eq!(idx["keyword_backend"], "tantivy", "{idx}");

    // Sneak a third row in through the FTS5 leg only, the way an FTS5-only
    // edit path leaves the Tantivy segments behind.
    let db_path = data.join("libraries").join("stale").join("library.db");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "INSERT INTO files(path, content_hash, size, mtime_ns) VALUES('c.md', 'h', 10, 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO chunks(id, path, ord, heading_path, line_start, line_end, content_hash, text) VALUES(3, 'c.md', 0, 'C', 1, 2, 'c', 'newsymbol gamma')",
            [],
        )
        .unwrap();
        let sync = keyword_backend().sync(&writer(&conn)).unwrap();
        assert_eq!(sync.added, 1);
    }

    let (ok, res) = inproc(
        &data,
        None,
        &[
            "library",
            "find",
            "--query",
            "newsymbol",
            "--mode",
            "keyword",
        ],
        None,
    );
    assert!(ok, "{res}");
    assert_eq!(res["libraries"][0]["keyword_backend"], "fts5", "{res}");
    assert_eq!(
        res["libraries"][0]["keyword_fallback"], "tantivy_stale",
        "{res}"
    );
    let hits = res["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1, "{res}");
    assert_eq!(hits[0]["path"], "c.md", "{res}");
}

fn writer(conn: &rusqlite::Connection) -> wefton_storage::st_store::LibraryDb {
    let path = std::path::Path::new(conn.path().unwrap());
    assert_eq!(path.file_name().unwrap(), "library.db");
    wefton_storage::st_store::open_library_db_write(
        path.parent().unwrap(),
        std::time::Duration::from_secs(2),
        false,
    )
    .unwrap()
    .unwrap()
}
