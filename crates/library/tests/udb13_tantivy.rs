//! ACCEPTANCE:

use rusqlite::{Connection, params};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};
use wefton_library::keyword::{
    Fts5Backend, KeywordBackend, TANTIVY_SCHEMA_PART, TantivyBackend,
    clear_tantivy_auto_threshold_for_test, set_tantivy_auto_threshold_for_test,
};
use wefton_library::search::{FindMode, FindScope, HybridFindRequest};
use wefton_library::{AddRequest, Registry};

fn test_tokenize(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut ascii = String::new();
    let mut cjk: Vec<char> = Vec::new();
    let flush_ascii = |buf: &mut String, out: &mut Vec<String>| {
        if !buf.is_empty() {
            out.push(buf.to_ascii_lowercase());
            buf.clear();
        }
    };
    let flush_cjk = |buf: &mut Vec<char>, out: &mut Vec<String>| {
        if buf.len() == 1 {
            out.push(buf[0].to_string());
        } else if buf.len() > 1 {
            for w in buf.windows(2) {
                let mut s = String::new();
                s.push(w[0]);
                s.push(w[1]);
                out.push(s);
            }
        }
        buf.clear();
    };
    for ch in s.chars() {
        let code = ch as u32;
        let is_cjk = (0x4E00..=0x9FFF).contains(&code) || (0x3400..=0x4DBF).contains(&code);
        if is_cjk {
            flush_ascii(&mut ascii, &mut out);
            cjk.push(ch);
        } else if ch.is_alphanumeric() {
            flush_cjk(&mut cjk, &mut out);
            ascii.push(ch);
        } else {
            flush_ascii(&mut ascii, &mut out);
            flush_cjk(&mut cjk, &mut out);
        }
    }
    flush_ascii(&mut ascii, &mut out);
    flush_cjk(&mut cjk, &mut out);
    out
}

fn setup_db() -> (Connection, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let conn = Connection::open(dir.path().join("library.db")).unwrap();
    conn.execute_batch(
        "PRAGMA foreign_keys=ON; \
         CREATE TABLE schema_parts(part TEXT PRIMARY KEY); \
         CREATE TABLE files(path TEXT PRIMARY KEY, content_hash TEXT NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL); \
         CREATE TABLE chunks(id INTEGER PRIMARY KEY, path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE, ord INTEGER NOT NULL, heading_path TEXT NOT NULL, line_start INTEGER NOT NULL, line_end INTEGER NOT NULL, content_hash TEXT NOT NULL, text TEXT NOT NULL, meta TEXT NOT NULL DEFAULT '{}', UNIQUE(path, ord));",
    )
    .unwrap();
    (conn, dir)
}

fn insert_chunk(conn: &Connection, id: i64, path: &str, heading: &str, text: &str) {
    conn.execute(
        "INSERT OR IGNORE INTO files(path, content_hash, size, mtime_ns) VALUES(?1, 'h', 10, 0)",
        params![path],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO chunks(id, path, ord, heading_path, line_start, line_end, content_hash, text, meta) VALUES(?1, ?2, ?3, ?4, 1, 2, 'c', ?5, '{}')",
        params![id, path, id, heading, text],
    )
    .unwrap();
}

#[test]
fn same_50_chunk_fixture_matches_fts5_top5_for_en_and_zh_tw() {
    let (conn, _db_dir) = setup_db();
    let en_topics = [
        "alpha_router",
        "beta_sandbox",
        "gamma_vector",
        "delta_quorum",
        "epsilon_ledger",
        "zeta_compiler",
        "eta_snapshot",
        "theta_pipeline",
        "iota_gateway",
        "kappa_manifest",
    ];
    let zh_topics = [
        "網路隔離規範",
        "向量索引快取",
        "全文檢索排序",
        "簽章驗證機制",
        "版本升級策略",
        "權限控管邊界",
        "表格解析引擎",
        "多媒體處理器",
        "系統日誌稽核",
        "備份還原流程",
    ];
    let mut id = 1i64;
    for (i, topic) in en_topics.iter().enumerate() {
        for copy in 0..3 {
            let repeats = 3 - copy;
            let body = format!(
                "{} shared_context doc_{i}_{copy}",
                std::iter::repeat_n(*topic, repeats)
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            insert_chunk(&conn, id, &format!("en_{i}_{copy}.md"), topic, &body);
            id += 1;
        }
    }
    for (i, topic) in zh_topics.iter().enumerate() {
        for copy in 0..2 {
            let body = format!("{topic} 繁體中文文件說明 第{i}章 第{copy}節 {topic}");
            insert_chunk(&conn, id, &format!("zh_{i}_{copy}.md"), topic, &body);
            id += 1;
        }
    }
    assert_eq!(id - 1, 50);

    let tmp = tempfile::tempdir().unwrap();
    let fts = Fts5Backend::new(test_tokenize);
    let tantivy = TantivyBackend::new(tmp.path().join("tantivy"), test_tokenize);
    let fts_sync = fts.sync(&writer(&conn)).unwrap();
    let tan_sync = tantivy.sync(&writer(&conn)).unwrap();
    assert_eq!(fts_sync.added, 50);
    assert_eq!(tan_sync.added, 50);

    let part_count: i64 = conn
        .query_row(
            "SELECT count(*) FROM schema_parts WHERE part=?1",
            params![TANTIVY_SCHEMA_PART],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(part_count, 1);

    for q in en_topics.iter().chain(zh_topics.iter()) {
        let f_ids: BTreeSet<i64> = fts
            .search(&conn, q, 5)
            .unwrap()
            .into_iter()
            .map(|h| h.chunk_id)
            .collect();
        let t_ids: BTreeSet<i64> = tantivy
            .search(&conn, q, 5)
            .unwrap()
            .into_iter()
            .map(|h| h.chunk_id)
            .collect();
        assert!(!f_ids.is_empty(), "empty FTS5 hits for {q}");
        assert_eq!(f_ids, t_ids, "top-5 mismatch for query {q}");
    }
}

#[test]
fn zh_tw_bigram_recall_1_0_in_tantivy() {
    let (conn, _db_dir) = setup_db();
    let text = "統一資料庫索引系統支援繁體中文全文檢索與混合向量排序引擎提供低延遲可驗證的引用片段同時確保離線執行與檔案完整性校驗在大型知識庫場景下能夠自動切換至高效能倒排索引並維持完整增量同步能力讓主控與代理快速定位關鍵設計決策與歷史脈絡而不依賴外部雲端服務本測試確認所有連續雙字詞皆能於倒排索引中精準召回不遺漏任何字元組合且回傳正確來源位置與摘要內容供後續檢視核對使用無誤並維持高效能穩定輸出結果完美達標";
    let chars: Vec<char> = text.chars().collect();
    assert!(chars.len() >= 180);
    insert_chunk(&conn, 1, "zh_long.md", "繁體測試", text);

    let tmp = tempfile::tempdir().unwrap();
    let tantivy = TantivyBackend::new(tmp.path().join("tantivy"), test_tokenize);
    tantivy.sync(&writer(&conn)).unwrap();

    let mut total = 0usize;
    let mut hits = 0usize;
    for w in chars.windows(2) {
        let bigram: String = w.iter().collect();
        total += 1;
        let res = tantivy.search(&conn, &bigram, 5).unwrap();
        if res.iter().any(|h| h.chunk_id == 1) {
            hits += 1;
        }
    }
    assert_eq!(hits, total, "expected recall 1.0 over all zh-TW bigrams");
}

#[test]
fn delete_edit_sync_and_idempotent_second_sync() {
    let (conn, _db_dir) = setup_db();
    insert_chunk(&conn, 1, "a.md", "A", "alphatoken");
    insert_chunk(&conn, 2, "b.md", "B", "betatoken");

    let tmp = tempfile::tempdir().unwrap();
    let tantivy = TantivyBackend::new(tmp.path().join("tantivy"), test_tokenize);
    let s1 = tantivy.sync(&writer(&conn)).unwrap();
    assert_eq!(s1.added, 2);
    assert_eq!(s1.removed, 0);

    let s2 = tantivy.sync(&writer(&conn)).unwrap();
    assert_eq!(s2.added, 0);
    assert_eq!(s2.removed, 0);

    conn.execute("DELETE FROM chunks WHERE id = 1", []).unwrap();
    conn.execute("DELETE FROM chunks WHERE id = 2", []).unwrap();
    insert_chunk(&conn, 3, "b.md", "B", "gammatoken");

    let s3 = tantivy.sync(&writer(&conn)).unwrap();
    assert_eq!(s3.added, 1);
    assert_eq!(s3.removed, 2);

    let s4 = tantivy.sync(&writer(&conn)).unwrap();
    assert_eq!(s4.added, 0);
    assert_eq!(s4.removed, 0);

    assert!(tantivy.search(&conn, "alphatoken", 5).unwrap().is_empty());
    assert!(tantivy.search(&conn, "betatoken", 5).unwrap().is_empty());
    let gamma = tantivy.search(&conn, "gammatoken", 5).unwrap();
    assert_eq!(gamma.len(), 1);
    assert_eq!(gamma[0].chunk_id, 3);
}

#[test]
fn same_id_edit_reindexes_new_text_and_forgets_old() {
    for backend_name in ["fts5", "tantivy"] {
        let (conn, _db_dir) = setup_db();
        insert_chunk(&conn, 1, "a.md", "A", "alphatoken");
        let tmp = tempfile::tempdir().unwrap();
        let run = |conn: &Connection| -> (usize, usize) {
            if backend_name == "fts5" {
                let fts = Fts5Backend::new(test_tokenize);
                let sync = fts.sync(&writer(conn)).unwrap();
                (sync.added, sync.removed)
            } else {
                let tantivy = TantivyBackend::new(tmp.path().join("tantivy"), test_tokenize);
                let sync = tantivy.sync(&writer(conn)).unwrap();
                (sync.added, sync.removed)
            }
        };
        assert_eq!(run(&conn), (1, 0), "{backend_name} initial sync");

        // In-place edit under the same chunk id (SQLite may reuse rowids, and
        // Tier-0 replacement can keep ids): the new text must become findable
        // and the old tokens must stop matching after one more sync.
        conn.execute("UPDATE chunks SET text = 'gammatoken' WHERE id = 1", [])
            .unwrap();
        let (added, removed) = run(&conn);
        assert_eq!((added, removed), (1, 0), "{backend_name} edit re-index");

        let search = |query: &str| {
            if backend_name == "fts5" {
                Fts5Backend::new(test_tokenize)
                    .search(&conn, query, 5)
                    .unwrap()
                    .iter()
                    .map(|h| h.chunk_id)
                    .collect::<Vec<_>>()
            } else {
                TantivyBackend::new(tmp.path().join("tantivy"), test_tokenize)
                    .search(&conn, query, 5)
                    .unwrap()
                    .iter()
                    .map(|h| h.chunk_id)
                    .collect::<Vec<_>>()
            }
        };
        assert_eq!(
            search("gammatoken"),
            vec![1],
            "{backend_name} new text found"
        );
        assert!(
            search("alphatoken").is_empty(),
            "{backend_name} old text must not match"
        );

        // Idempotent: a further sync changes nothing.
        assert_eq!(run(&conn), (0, 0), "{backend_name} steady sync");
    }
}

fn first_idx_file(dir: &Path) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(top) = stack.pop() {
        let entries = fs::read_dir(top).ok()?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "idx") {
                return Some(path);
            }
        }
    }
    None
}

#[test]
fn corrupt_segment_file_rebuilds_from_sqlite() {
    let (conn, _db_dir) = setup_db();
    insert_chunk(&conn, 1, "a.md", "A", "alphatoken");
    insert_chunk(&conn, 2, "b.md", "B", "betatoken");

    let tmp = tempfile::tempdir().unwrap();
    let tan_dir = tmp.path().join("tantivy");
    let tantivy = TantivyBackend::new(&tan_dir, test_tokenize);
    let first = tantivy.sync(&writer(&conn)).unwrap();
    assert_eq!(first.added, 2);

    // Damage one inverted-index segment file the way a torn write would.
    let idx = first_idx_file(&tan_dir).expect("tantivy must write at least one .idx file");
    let len = fs::metadata(&idx).unwrap().len();
    assert!(
        len > 0,
        "segment .idx file must be non-empty before truncation"
    );
    fs::write(&idx, b"").unwrap();

    // The next sync must detect the damage, rebuild the index from SQLite,
    // and report the re-added documents instead of failing the index run.
    let rebuilt = TantivyBackend::new(&tan_dir, test_tokenize)
        .sync(&writer(&conn))
        .unwrap();
    assert_eq!(rebuilt.added, 2, "corrupt index must rebuild all rows");
    assert_eq!(rebuilt.removed, 0);

    let gamma = TantivyBackend::new(&tan_dir, test_tokenize)
        .search(&conn, "alphatoken", 5)
        .unwrap();
    assert_eq!(gamma.len(), 1);
    assert_eq!(gamma[0].chunk_id, 1);
    let steady = TantivyBackend::new(&tan_dir, test_tokenize)
        .sync(&writer(&conn))
        .unwrap();
    assert_eq!((steady.added, steady.removed), (0, 0));
}

#[test]
fn concurrent_search_during_commit_has_no_error() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("library.db");
    let tan_dir = tmp.path().join("tantivy");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; \
         CREATE TABLE schema_parts(part TEXT PRIMARY KEY); \
         CREATE TABLE files(path TEXT PRIMARY KEY, content_hash TEXT NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL); \
         CREATE TABLE chunks(id INTEGER PRIMARY KEY, path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE, ord INTEGER NOT NULL, heading_path TEXT NOT NULL, line_start INTEGER NOT NULL, line_end INTEGER NOT NULL, content_hash TEXT NOT NULL, text TEXT NOT NULL, meta TEXT NOT NULL DEFAULT '{}', UNIQUE(path, ord));",
    )
    .unwrap();
    for i in 1..=20 {
        insert_chunk(
            &conn,
            i,
            &format!("doc_{i}.md"),
            "H",
            "shared_concurrent_term",
        );
    }
    let writer_backend = TantivyBackend::new(&tan_dir, test_tokenize);
    writer_backend.sync(&writer(&conn)).unwrap();

    let barrier = Arc::new(Barrier::new(2));
    let reader_barrier = Arc::clone(&barrier);
    let reader_db = db_path.clone();
    let reader_dir = tan_dir.clone();
    let handle = std::thread::spawn(move || {
        let rconn = Connection::open(&reader_db).unwrap();
        let rback = TantivyBackend::new(reader_dir, test_tokenize);
        reader_barrier.wait();
        for _ in 0..10 {
            let hits = rback.search(&rconn, "shared_concurrent_term", 5).unwrap();
            assert!(!hits.is_empty());
        }
    });

    barrier.wait();
    for i in 21..=35 {
        insert_chunk(
            &conn,
            i,
            &format!("doc_{i}.md"),
            "H",
            "shared_concurrent_term",
        );
    }
    writer_backend.sync(&writer(&conn)).unwrap();
    handle.join().unwrap();
}

#[test]
fn auto_threshold_switches_to_tantivy_and_corrupt_dir_falls_back_then_rebuilds() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let docs = tmp.path().join("docs");
    fs::create_dir_all(&docs).unwrap();
    for i in 0..6 {
        fs::write(
            docs.join(format!("note_{i}.md")),
            format!("# Section {i}\nTantivy fallback needle{i} verification text.\n"),
        )
        .unwrap();
    }

    let reg = Registry::new(data.clone());
    reg.add(AddRequest {
        root: docs.clone(),
        scope: "global".into(),
        id: Some("biglib".into()),
        include: vec![],
        exclude: vec![],
    })
    .unwrap();

    set_tantivy_auto_threshold_for_test(3);
    let fts = Fts5Backend::new(test_tokenize);
    let idx = reg
        .index_with_backends("biglib", Some(&fts), None, true)
        .unwrap();
    assert_eq!(idx.json()["keyword_backend"], "tantivy");

    let req = HybridFindRequest {
        query: "needle2".into(),
        scope: FindScope::Global,
        libraries: vec!["biglib".into()],
        project: None,
        k: 5,
        byte_budget: 4000,
        mode: FindMode::Keyword,
    };
    let res1 = reg.hybrid_find(&fts, None, None, &req).unwrap();
    assert_eq!(res1.libraries[0].keyword_backend, "tantivy");
    assert_eq!(res1.libraries[0].keyword_fallback, None);
    assert_eq!(res1.hits.len(), 1);

    let tan_dir = data.join("libraries").join("biglib").join("tantivy");
    fs::write(tan_dir.join("meta.json"), b"{corrupt_json").unwrap();

    let res2 = reg.hybrid_find(&fts, None, None, &req).unwrap();
    assert_eq!(res2.libraries[0].keyword_backend, "fts5");
    assert_eq!(
        res2.libraries[0].keyword_fallback.as_deref(),
        Some("tantivy_corrupt")
    );
    assert_eq!(res2.hits.len(), 1);

    let idx2 = reg
        .index_with_backends("biglib", Some(&fts), None, true)
        .unwrap();
    assert_eq!(idx2.json()["keyword_backend"], "tantivy");
    let res3 = reg.hybrid_find(&fts, None, None, &req).unwrap();
    assert_eq!(res3.libraries[0].keyword_backend, "tantivy");
    assert_eq!(res3.libraries[0].keyword_fallback, None);
    assert_eq!(res3.hits.len(), 1);

    clear_tantivy_auto_threshold_for_test();
}

#[test]
fn tantivy_filename_substring_and_long_owner_priority() {
    let (conn, _db_dir) = setup_db();
    let long_body = std::iter::repeat_n("filler", 1000)
        .collect::<Vec<_>>()
        .join(" ");
    insert_chunk(&conn, 1, "docs/TARGET-NOTE.md", "Owner", &long_body);
    insert_chunk(&conn, 2, "docs/plan.md", "Plan", "target note short");
    insert_chunk(
        &conn,
        3,
        "design/COMPETITOR-LONG.md",
        "Other",
        "unrelated content",
    );
    let tmp = tempfile::tempdir().unwrap();
    let tantivy = TantivyBackend::new(tmp.path().join("tantivy"), test_tokenize);
    tantivy.sync(&writer(&conn)).unwrap();
    let hits = tantivy.search(&conn, "TARGET-NOTE.md", 10).unwrap();
    assert!(hits.len() >= 2, "both must hit: {hits:?}");
    assert_eq!(
        hits[0].chunk_id, 1,
        "long owner must outrank short quoter: {hits:?}"
    );
    let hits = tantivy.search(&conn, "compet", 10).unwrap();
    assert_eq!(hits.len(), 1, "substring filename query must hit: {hits:?}");
    assert_eq!(hits[0].chunk_id, 3);
}

#[test]
fn tantivy_tie_group_beyond_eight_times_limit_uses_recency() {
    let (conn, _db_dir) = setup_db();
    // 120 tied hits for a limit of 10: more than 8 x limit.
    for i in 0..120 {
        insert_chunk(
            &conn,
            i + 1,
            &format!("tied{i:03}.md"),
            "Same",
            "alpha beta gamma shared passage",
        );
    }
    conn.execute(
        "UPDATE files SET mtime_ns = 999999 WHERE path = 'tied119.md'",
        [],
    )
    .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let tantivy = TantivyBackend::new(tmp.path().join("tantivy"), test_tokenize);
    tantivy.sync(&writer(&conn)).unwrap();
    let hits = tantivy.search(&conn, "alpha", 10).unwrap();
    assert_eq!(hits.len(), 10, "{hits:?}");
    assert_eq!(
        hits[0].path,
        "tied119.md",
        "newest in tie group beyond cutoff must win: {:?}",
        hits.iter().map(|h| &h.path).collect::<Vec<_>>()
    );
}

fn writer(conn: &Connection) -> wefton_storage::st_store::LibraryDb {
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
