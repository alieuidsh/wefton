use super::*;
use crate::ingest::pdf_detect::pdfium_unavailable_error;
use crate::keyword::{Fts5Backend, KeywordBackend};
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use rusqlite::{Connection, params};
use std::io::Cursor;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

const DDL: &str = "
PRAGMA foreign_keys=ON;
CREATE TABLE schema_parts(part TEXT PRIMARY KEY);
CREATE TABLE files(path TEXT PRIMARY KEY, content_hash TEXT NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL);
CREATE TABLE chunks(
    id INTEGER PRIMARY KEY,
    path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE,
    ord INTEGER NOT NULL,
    heading_path TEXT NOT NULL,
    line_start INTEGER NOT NULL,
    line_end INTEGER NOT NULL,
    content_hash TEXT NOT NULL,
    text TEXT NOT NULL,
    meta TEXT NOT NULL DEFAULT '{}',
    UNIQUE(path, ord)
);
";

fn sample_png(w: u32, h: u32, shade: u8) -> Vec<u8> {
    let img = RgbaImage::from_pixel(w, h, Rgba([shade, shade, 250, 255]));
    let mut buf = Vec::new();
    DynamicImage::ImageRgba8(img)
        .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
        .unwrap();
    buf
}

struct DummyRenderer {
    w: u32,
    h: u32,
}

impl Default for DummyRenderer {
    fn default() -> Self {
        Self { w: 64, h: 64 }
    }
}

impl PageRenderer for DummyRenderer {
    fn render_page(&self, _pdf: &Path, page: u32, _dpi: u32) -> Result<Vec<u8>, WeftonError> {
        Ok(sample_png(self.w, self.h, (page % 200) as u8))
    }
}

struct UnavailablePdfiumRenderer;

impl PageRenderer for UnavailablePdfiumRenderer {
    fn render_page(&self, _pdf: &Path, _page: u32, _dpi: u32) -> Result<Vec<u8>, WeftonError> {
        Err(pdfium_unavailable_error(
            "PDFium native library (libpdfium.so) not found; native runtime binary is not bundled",
        ))
    }
}

type QuotaHandler = Box<dyn Fn(&str) -> Option<f64> + Send + Sync>;

struct DynamicQuota {
    handler: QuotaHandler,
}

impl DynamicQuota {
    fn both(codex: Option<f64>, muse: Option<f64>) -> Self {
        Self {
            handler: Box::new(move |v| match v {
                VENDOR_CODEX => codex,
                VENDOR_MUSE => muse,
                _ => None,
            }),
        }
    }
}

impl QuotaProbe for DynamicQuota {
    fn remaining_percent(&self, vendor: &str) -> Option<f64> {
        (self.handler)(vendor)
    }
}

type FnHandler = Box<dyn Fn(&str, &[u8], &str) -> Result<Tier2Reply, WeftonError> + Send + Sync>;

struct FnRuntime {
    calls: Mutex<Vec<(String, u32, u32, String)>>,
    handler: FnHandler,
}

impl FnRuntime {
    fn new(
        f: impl Fn(&str, &[u8], &str) -> Result<Tier2Reply, WeftonError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            handler: Box::new(f),
        }
    }

    fn calls(&self) -> Vec<(String, u32, u32, String)> {
        self.calls.lock().unwrap().clone()
    }
}

impl Tier2Runtime for FnRuntime {
    fn read(
        &self,
        vendor: &str,
        png: &[u8],
        prompt: &str,
        _deadline: Duration,
    ) -> Result<Tier2Reply, WeftonError> {
        let decoded = image::load_from_memory_with_format(png, ImageFormat::Png).unwrap();
        self.calls.lock().unwrap().push((
            vendor.to_owned(),
            decoded.width(),
            decoded.height(),
            prompt.to_owned(),
        ));
        (self.handler)(vendor, png, prompt)
    }
}

fn seed_pdf(conn: &Connection, path: &str, hash: &str, pages: &[(u32, &str, &str)]) {
    conn.execute(
        "INSERT OR REPLACE INTO files(path, content_hash, size, mtime_ns) VALUES (?1, ?2, 100, 1)",
        params![path, hash],
    )
    .unwrap();
    conn.execute("DELETE FROM chunks WHERE path=?1", params![path])
        .unwrap();
    for (ord, (page, reason, text)) in pages.iter().enumerate() {
        let meta = json!({
            "page": page,
            "needs_tier2": true,
            "tier2_reason": reason,
        })
        .to_string();
        conn.execute(
            "INSERT INTO chunks(path, ord, heading_path, line_start, line_end, content_hash, text, meta) \
             VALUES (?1, ?2, ?3, 1, 1, ?4, ?5, ?6)",
            params![
                path,
                ord as i64,
                format!("p.{page}"),
                hash_bytes(format!("{page}:{text}").as_bytes()),
                text,
                meta,
            ],
        )
        .unwrap();
    }
}

fn simple_tokenize(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
}

fn tile_count(prompt: &str) -> usize {
    prompt
        .split_whitespace()
        .nth(2)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(1)
}

#[test]
fn red_verify_rejects_duplicate_rows_precision_loss_headers_and_unreadable() {
    assert!(
        !verify::tables_agree(
            "| Row | Val |\n| --- | --- |\n| X | 1 |\n| X | 2 |",
            "| Row | Val |\n| --- | --- |\n| X | 9 |\n| X | 2 |"
        ),
        "duplicate row labels must not overwrite earlier rows"
    );
    assert!(
        !verify::tables_agree(
            "| Row | Val |\n| --- | --- |\n| A | 1.0000001 |",
            "| Row | Val |\n| --- | --- |\n| A | 1.0000002 |"
        ),
        "significant digits past 6 decimals must be preserved"
    );
    assert!(
        !verify::tables_agree("[?]", "[?]"),
        "two [?] replies must never verify as true"
    );
    assert!(
        !verify::tables_agree("no table here", "no table here"),
        "absent tables must not verify as true"
    );
    assert!(
        !verify::tables_agree(
            "| Metric | 2024 | 2025 |\n| | Q1 | Q1 |\n| --- | --- | --- |\n| Rev | 10 | 20 |",
            "| Metric | 2024 | 2025 |\n| | Q1 | Q1 |\n| --- | --- | --- |\n| Rev | 99 | 20 |"
        ),
        "multi-row column header ancestry must distinguish repeated subheaders"
    );
    assert!(
        !verify::tables_agree(
            "| Metric | Val | Val |\n| --- | --- | --- |\n| Rev | 10 | 20 |",
            "| Metric | Val | Val |\n| --- | --- | --- |\n| Rev | 99 | 20 |"
        ),
        "repeated column headers must preserve multiplicity"
    );
    assert!(verify::tables_agree(
        "| Metric | Val |\n| --- | --- |\n| Rev | 1,234 |\n| Delta | \u{2212}5 |\n| Pct | 5.0% |",
        "| Metric | Val |\n| --- | --- |\n| Rev | 1234 |\n| Delta | -5 |\n| Pct | 5% |"
    ));
}

#[test]
fn red_late_tier2_reply_must_not_overwrite_newer_document() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("library.db");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(DDL).unwrap();
    seed_pdf(&conn, "doc.pdf", "oldhash", &[(1, "scan", "old tier0")]);

    let db_for_race = db_path.clone();
    let rt = FnRuntime::new(move |_, _, _| {
        let other = Connection::open(&db_for_race).unwrap();
        other
            .execute(
                "UPDATE files SET content_hash='newhash' WHERE path='doc.pdf'",
                [],
            )
            .unwrap();
        other
            .execute("DELETE FROM chunks WHERE path='doc.pdf'", [])
            .unwrap();
        other
            .execute(
                "INSERT INTO chunks(path, ord, heading_path, line_start, line_end, content_hash, text, meta) \
                 VALUES ('doc.pdf', 0, 'p.1', 1, 1, 'newh', 'new document content', '{\"page\":1}')",
                [],
            )
            .unwrap();
        other
            .execute("DELETE FROM tier2_pages WHERE path='doc.pdf'", [])
            .unwrap();
        Ok(Tier2Reply {
            text: "=== tile 1 ===\nreading from old file".into(),
            tokens_in: 100,
            tokens_out: 20,
        })
    });

    let summary = run_tier2_pass(
        &writer(&conn),
        tmp.path(),
        &DummyRenderer::default(),
        &rt,
        &DynamicQuota::both(Some(80.0), Some(80.0)),
        &Tier2Config::default(),
    )
    .unwrap();

    let done = summary.vendors.get(VENDOR_CODEX).map_or(0, |s| s.done);
    assert_eq!(
        done, 0,
        "stale late reply must not report done: {summary:?}"
    );
    let text: String = conn
        .query_row("SELECT text FROM chunks WHERE path='doc.pdf'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(text, "new document content");
}

#[test]
fn red_tier2_replacement_is_searchable_after_fts5_sync() {
    let tmp = tempfile::tempdir().unwrap();
    let conn = Connection::open(tmp.path().join("library.db")).unwrap();
    conn.execute_batch(DDL).unwrap();
    seed_pdf(&conn, "s.pdf", "h1", &[(1, "scan", "oldtierzeroterm")]);

    let fts = Fts5Backend::new(simple_tokenize);
    fts.sync(&writer(&conn)).unwrap();
    assert_eq!(fts.search(&conn, "oldtierzeroterm", 5).unwrap().len(), 1);

    let rt = FnRuntime::new(|_, _, _| {
        Ok(Tier2Reply {
            text: "=== tile 1 ===\nnewtiertwoterm recovered".into(),
            tokens_in: 50,
            tokens_out: 10,
        })
    });
    run_tier2_pass(
        &writer(&conn),
        tmp.path(),
        &DummyRenderer::default(),
        &rt,
        &DynamicQuota::both(Some(80.0), Some(80.0)),
        &Tier2Config::default(),
    )
    .unwrap();

    let sync = fts.sync(&writer(&conn)).unwrap();
    assert!(
        sync.added >= 1,
        "fresh chunk id must be picked up by sync: {sync:?}"
    );
    assert_eq!(fts.search(&conn, "newtiertwoterm", 5).unwrap().len(), 1);
    assert_eq!(fts.search(&conn, "oldtierzeroterm", 5).unwrap().len(), 0);
}

#[test]
fn red_scan_retry_rechecks_quota_and_fails_on_timeout_without_committing_marker() {
    let tmp = tempfile::tempdir().unwrap();
    let conn = Connection::open(tmp.path().join("library.db")).unwrap();
    conn.execute_batch(DDL).unwrap();
    seed_pdf(
        &conn,
        "scan.pdf",
        "sh1",
        &[(1, "scan", "tier0 p1"), (2, "scan", "tier0 p2")],
    );

    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let calls_for_quota = calls.clone();
    let quota = DynamicQuota {
        handler: Box::new(move |v| {
            if v == VENDOR_CODEX {
                if calls_for_quota.load(Ordering::SeqCst) == 0 {
                    Some(80.0)
                } else {
                    Some(3.0)
                }
            } else {
                None
            }
        }),
    };
    let calls_for_rt = calls.clone();
    let rt = FnRuntime::new(move |_, _, _| {
        calls_for_rt.fetch_add(1, Ordering::SeqCst);
        Ok(Tier2Reply {
            text: "=== tile 1 ===\nPage one text\n=== tile 2 ===\n[?]\n".into(),
            tokens_in: 100,
            tokens_out: 20,
        })
    });

    let summary = run_tier2_pass(
        &writer(&conn),
        tmp.path(),
        &DummyRenderer::default(),
        &rt,
        &quota,
        &Tier2Config::default(),
    )
    .unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "retry must recheck quota and not send when below floor"
    );
    assert!(
        summary
            .notices
            .iter()
            .any(|n| n.starts_with("tier2_paused:")),
        "must record pause notice: {summary:?}"
    );
    let p2_status: String = conn
        .query_row(
            "SELECT status FROM tier2_pages WHERE path='scan.pdf' AND page=2",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(p2_status, "pending");

    let timeout_rt = FnRuntime::new(|_, _, prompt| {
        if tile_count(prompt) == 1 {
            return Err(error(ErrorCode::IoError, "retry timed out"));
        }
        Ok(Tier2Reply {
            text: "=== tile 1 ===\n[?]\n".into(),
            tokens_in: 100,
            tokens_out: 10,
        })
    });
    let subdir = tmp.path().join("library2");
    std::fs::create_dir(&subdir).unwrap();
    let conn2 = Connection::open(subdir.join("library.db")).unwrap();
    conn2.execute_batch(DDL).unwrap();
    seed_pdf(
        &conn2,
        "scan2.pdf",
        "sh2",
        &[(1, "scan", "keep p1"), (2, "scan", "keep p2")],
    );
    let timeout_rt2 = FnRuntime::new(|_, _, prompt| {
        if tile_count(prompt) == 1 {
            return Err(error(ErrorCode::IoError, "retry timed out"));
        }
        Ok(Tier2Reply {
            text: "=== tile 1 ===\nGood page 1\n=== tile 2 ===\n[?]\n".into(),
            tokens_in: 100,
            tokens_out: 20,
        })
    });
    let s2 = run_tier2_pass(
        &writer(&conn2),
        tmp.path(),
        &DummyRenderer::default(),
        &timeout_rt2,
        &DynamicQuota::both(Some(80.0), Some(80.0)),
        &Tier2Config::default(),
    )
    .unwrap();
    let _ = timeout_rt;
    assert_eq!(s2.vendors[VENDOR_CODEX].done, 1);
    assert_eq!(s2.vendors[VENDOR_CODEX].failed, 1);
    let p2_text: String = conn2
        .query_row(
            "SELECT text FROM chunks WHERE path='scan2.pdf' AND heading_path='p.2'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        p2_text, "keep p2",
        "failed scan retry must preserve Tier-0 text"
    );
}

#[test]
fn red_verifier_retry_cap_low_quota_defer_and_verifier_mosaic_layout() {
    let tmp = tempfile::tempdir().unwrap();
    let subdir = tmp.path().join("v_retry");
    std::fs::create_dir(&subdir).unwrap();
    let conn = Connection::open(subdir.join("library.db")).unwrap();
    conn.execute_batch(DDL).unwrap();
    seed_pdf(&conn, "t.pdf", "th1", &[(1, "hard-table", "raw table")]);

    let rt_timeout = FnRuntime::new(|vendor, _, _| {
        if vendor == VENDOR_CODEX {
            Ok(Tier2Reply {
                text: "=== tile 1 ===\n| K | V |\n| --- | --- |\n| A | 10 |\n".into(),
                tokens_in: 100,
                tokens_out: 20,
            })
        } else {
            Err(error(ErrorCode::IoError, "verifier timeout"))
        }
    });

    for _ in 0..3 {
        run_tier2_pass(
            &writer(&conn),
            tmp.path(),
            &DummyRenderer::default(),
            &rt_timeout,
            &DynamicQuota::both(Some(80.0), Some(80.0)),
            &Tier2Config::default(),
        )
        .unwrap();
    }
    let (status, retries): (String, i64) = conn
        .query_row(
            "SELECT status, retries FROM tier2_pages WHERE path='t.pdf' AND page=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(status, "failed");
    assert_eq!(retries, 2);
    assert!(
        rt_timeout.calls().len() <= 4,
        "verifier failure must stop after one retry, got {} calls",
        rt_timeout.calls().len()
    );

    let subdir = tmp.path().join("v_quota");
    std::fs::create_dir(&subdir).unwrap();
    let conn_q = Connection::open(subdir.join("library.db")).unwrap();
    conn_q.execute_batch(DDL).unwrap();
    seed_pdf(&conn_q, "tq.pdf", "thq", &[(1, "hard-table", "raw")]);
    let rt_q = FnRuntime::new(|_, _, _| {
        Ok(Tier2Reply {
            text: "=== tile 1 ===\n| K | V |\n| --- | --- |\n| A | 1 |\n".into(),
            tokens_in: 10,
            tokens_out: 10,
        })
    });
    let paused = run_tier2_pass(
        &writer(&conn_q),
        tmp.path(),
        &DummyRenderer::default(),
        &rt_q,
        &DynamicQuota::both(Some(80.0), Some(4.0)),
        &Tier2Config::default(),
    )
    .unwrap();
    assert!(
        rt_q.calls().is_empty(),
        "low verifier quota must defer primary send"
    );
    assert!(
        paused
            .notices
            .iter()
            .any(|n| n == "tier2_paused:meta.muse:4.0"),
        "{paused:?}"
    );

    let subdir = tmp.path().join("v_mosaic");
    std::fs::create_dir(&subdir).unwrap();
    let conn_m = Connection::open(subdir.join("library.db")).unwrap();
    conn_m.execute_batch(DDL).unwrap();
    let pages: Vec<(u32, &str, &str)> = (1..=12).map(|p| (p, "hard-table", "raw")).collect();
    seed_pdf(&conn_m, "big.pdf", "hb", &pages);
    let rt_m = FnRuntime::new(|_, _, prompt| {
        let n = tile_count(prompt);
        let mut text = String::new();
        for i in 1..=n {
            text.push_str(&format!(
                "=== tile {i} ===\n| K | V |\n| --- | --- |\n| R | 42 |\n"
            ));
        }
        Ok(Tier2Reply {
            text,
            tokens_in: 100,
            tokens_out: 50,
        })
    });
    let cfg = Tier2Config {
        primary_vendor: VENDOR_MUSE.to_owned(),
        ..Default::default()
    };
    let res_m = run_tier2_pass(
        &writer(&conn_m),
        tmp.path(),
        // Six tiles still exceed the verifier's long-side limit before scaling.
        &DummyRenderer { w: 800, h: 16 },
        &rt_m,
        &DynamicQuota::both(Some(80.0), Some(80.0)),
        &cfg,
    )
    .unwrap();
    assert_eq!(res_m.vendors[VENDOR_MUSE].done, 12);
    let codex_calls: Vec<_> = rt_m
        .calls()
        .into_iter()
        .filter(|(v, _, _, _)| v == VENDOR_CODEX)
        .collect();
    assert_eq!(
        codex_calls.len(),
        2,
        "12 Muse tiles must split into two 6-tile Codex verifier packets: {codex_calls:?}"
    );
    for (_, w, h, prompt) in codex_calls {
        assert!(prompt.contains("Read all 6"), "{prompt}");
        assert!(
            w.max(h) <= CODEX_LONG_SIDE,
            "Codex verifier mosaic exceeded 2048px: {w}x{h}"
        );
    }
}

#[test]
fn red_deletion_cleanup_single_page_edit_mtime_restore_and_missing_pdfium() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let lib_dir = data.join("libraries").join("l1");
    std::fs::create_dir_all(&lib_dir).unwrap();
    let db_path = lib_dir.join("library.db");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(DDL).unwrap();
    seed_pdf(&conn, "a.pdf", "ha1", &[(1, "scan", "tier0 a")]);
    drop(conn);

    let s_missing = run_library_tier2_if_needed(
        &data,
        "l1",
        tmp.path(),
        &UnavailablePdfiumRenderer,
        &FnRuntime::new(|_, _, _| unreachable!()),
        &DynamicQuota::both(Some(80.0), Some(80.0)),
        &Tier2Config::default(),
    )
    .unwrap()
    .expect("missing pdfium must return summary");
    assert!(
        s_missing.notices.iter().any(|n| n == "pdfium_unavailable"),
        "must surface pdfium_unavailable notice: {s_missing:?}"
    );
    let conn = Connection::open(&db_path).unwrap();
    let (st, ret): (String, i64) = conn
        .query_row(
            "SELECT status, retries FROM tier2_pages WHERE path='a.pdf' AND page=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(st, "pending");
    assert_eq!(ret, 0);

    conn.execute("DELETE FROM files WHERE path='a.pdf'", [])
        .unwrap();
    drop(conn);
    let _ = run_library_tier2_if_needed(
        &data,
        "l1",
        tmp.path(),
        &DummyRenderer::default(),
        &FnRuntime::new(|_, _, _| unreachable!()),
        &DynamicQuota::both(Some(80.0), Some(80.0)),
        &Tier2Config::default(),
    )
    .unwrap();
    let conn = Connection::open(&db_path).unwrap();
    let leftover: i64 = conn
        .query_row("SELECT count(*) FROM tier2_pages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        leftover, 0,
        "deleting last flagged file must clean up tier2_pages"
    );
    drop(conn);

    let subdir = tmp.path().join("inc");
    std::fs::create_dir(&subdir).unwrap();
    let conn_inc = Connection::open(subdir.join("library.db")).unwrap();
    conn_inc.execute_batch(DDL).unwrap();
    seed_pdf(
        &conn_inc,
        "multi.pdf",
        "hm1",
        &[
            (1, "scan", "page one raw"),
            (2, "scan", "page two raw"),
            (3, "scan", "page three raw"),
        ],
    );
    let rt_inc = FnRuntime::new(|_, _, prompt| {
        let n = tile_count(prompt);
        let mut text = String::new();
        for i in 1..=n {
            text.push_str(&format!("=== tile {i} ===\nclean page {i}\n"));
        }
        Ok(Tier2Reply {
            text,
            tokens_in: 100,
            tokens_out: 30,
        })
    });
    run_tier2_pass(
        &writer(&conn_inc),
        tmp.path(),
        &DummyRenderer::default(),
        &rt_inc,
        &DynamicQuota::both(Some(80.0), Some(80.0)),
        &Tier2Config::default(),
    )
    .unwrap();

    seed_pdf(
        &conn_inc,
        "multi.pdf",
        "hm1",
        &[
            (1, "scan", "page one raw"),
            (2, "scan", "page two raw"),
            (3, "scan", "page three raw"),
        ],
    );
    let before_mtime = rt_inc.calls().len();
    run_tier2_pass(
        &writer(&conn_inc),
        tmp.path(),
        &DummyRenderer::default(),
        &rt_inc,
        &DynamicQuota::both(Some(80.0), Some(80.0)),
        &Tier2Config::default(),
    )
    .unwrap();
    assert_eq!(
        rt_inc.calls().len(),
        before_mtime,
        "mtime re-parse with same file_hash must send 0 packets"
    );
    let restored_p1: String = conn_inc
        .query_row(
            "SELECT text FROM chunks WHERE path='multi.pdf' AND heading_path='p.1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        restored_p1.contains("clean page 1"),
        "mtime re-parse must restore cached tier2 chunk, got: {restored_p1}"
    );

    seed_pdf(
        &conn_inc,
        "multi.pdf",
        "hm2",
        &[
            (1, "scan", "page one raw"),
            (2, "scan", "page two EDITED raw"),
            (3, "scan", "page three raw"),
        ],
    );
    let before_edit = rt_inc.calls().len();
    run_tier2_pass(
        &writer(&conn_inc),
        tmp.path(),
        &DummyRenderer::default(),
        &rt_inc,
        &DynamicQuota::both(Some(80.0), Some(80.0)),
        &Tier2Config::default(),
    )
    .unwrap();
    let new_calls = &rt_inc.calls()[before_edit..];
    assert_eq!(new_calls.len(), 1);
    assert!(
        new_calls[0].3.contains("Read all 1"),
        "single-page edit must send packet for edited page only: {new_calls:?}"
    );
}

#[test]
fn red_wrapper_propagates_db_error_instead_of_swallowing() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let lib_dir = data.join("libraries").join("broken");
    std::fs::create_dir_all(&lib_dir).unwrap();
    std::fs::write(lib_dir.join("library.db"), b"not a sqlite database").unwrap();
    let res = run_library_tier2_if_needed(
        &data,
        "broken",
        tmp.path(),
        &DummyRenderer::default(),
        &FnRuntime::new(|_, _, _| unreachable!()),
        &DynamicQuota::both(Some(80.0), Some(80.0)),
        &Tier2Config::default(),
    );
    assert!(
        res.is_err(),
        "corrupt library.db must return Err, not Ok(None): {res:?}"
    );
}

#[test]
fn a_stop_leaves_the_unread_pages_waiting_and_keeps_what_was_done() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("doc.pdf");
    std::fs::write(&path, b"pdf").unwrap();
    let hash = hash_bytes(b"pdf");
    let conn = Connection::open(dir.path().join("library.db")).unwrap();
    conn.execute_batch(DDL).unwrap();
    let pages: Vec<(u32, &str, &str)> = (1..=40).map(|p| (p, "scan", "")).collect();
    seed_pdf(&conn, "doc.pdf", &hash, &pages);
    let sent = std::sync::Arc::new(AtomicUsize::new(0));
    let count = sent.clone();
    let runtime = FnRuntime::new(move |_, _, prompt| {
        if count.fetch_add(1, Ordering::SeqCst) > 0 {
            let mut error = WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Conflict,
                message: "stop".into(),
                details: Default::default(),
            };
            error.details.insert(
                TIER2_STOP.into(),
                wefton_foundation::core_error::JsonValue::String("tier2_cap_reached".into()),
            );
            return Err(error);
        }
        let text = (1..=tile_count(prompt))
            .map(|n| format!("=== tile {n} ===\nread text\n"))
            .collect();
        Ok(Tier2Reply {
            text,
            tokens_in: 1,
            tokens_out: 1,
        })
    });
    let summary = run_tier2_pass(
        &writer(&conn),
        dir.path(),
        &DummyRenderer::default(),
        &runtime,
        &DynamicQuota::both(Some(90.0), Some(90.0)),
        &Tier2Config::default(),
    )
    .unwrap();
    let stats = &summary.vendors[VENDOR_CODEX];
    assert_eq!(sent.load(Ordering::SeqCst), 2, "nothing after the stop");
    assert_eq!(stats.failed, 0, "{summary:?}");
    assert!(stats.done > 0, "{summary:?}");
    assert_eq!(stats.done + stats.pending, 40, "{summary:?}");
}

pub(super) fn writer(conn: &Connection) -> wefton_storage::st_store::LibraryDb {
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
