use super::tests::writer;
use super::*;
use crate::embed::{EmbedKind, Embedder, VectorIndex, embed_missing};
use crate::ingest::pdf_detect::pdfium_unavailable_error;
use crate::keyword::{Fts5Backend, KeywordBackend, TantivyBackend};
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use rusqlite::{Connection, params};
use std::fs::OpenOptions;
use std::io::Cursor;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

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

fn png_with_shade(shade: u8) -> Vec<u8> {
    let img = RgbaImage::from_pixel(32, 32, Rgba([shade, shade, 200, 255]));
    let mut buf = Vec::new();
    DynamicImage::ImageRgba8(img)
        .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
        .unwrap();
    buf
}

struct ShadeRenderer {
    shades: Arc<Mutex<BTreeMap<u32, u8>>>,
}

impl PageRenderer for ShadeRenderer {
    fn render_page(&self, _pdf: &Path, page: u32, _dpi: u32) -> Result<Vec<u8>, WeftonError> {
        let shade = self
            .shades
            .lock()
            .unwrap()
            .get(&page)
            .copied()
            .unwrap_or((page % 200) as u8);
        Ok(png_with_shade(shade))
    }
}

type QuotaHandler = Box<dyn Fn(&str) -> Option<f64> + Send + Sync>;

struct QuotaFn(QuotaHandler);

impl QuotaProbe for QuotaFn {
    fn remaining_percent(&self, vendor: &str) -> Option<f64> {
        (self.0)(vendor)
    }
}

type ReplyFn = Box<dyn Fn(&str, &str) -> Result<Tier2Reply, WeftonError> + Send + Sync>;

struct CountingRuntime {
    calls: Mutex<Vec<(String, String)>>,
    handler: ReplyFn,
}

impl CountingRuntime {
    fn new(
        f: impl Fn(&str, &str) -> Result<Tier2Reply, WeftonError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            handler: Box::new(f),
        }
    }

    fn calls(&self) -> Vec<(String, String)> {
        self.calls.lock().unwrap().clone()
    }
}

impl Tier2Runtime for CountingRuntime {
    fn read(
        &self,
        vendor: &str,
        _png: &[u8],
        prompt: &str,
        _deadline: Duration,
    ) -> Result<Tier2Reply, WeftonError> {
        self.calls
            .lock()
            .unwrap()
            .push((vendor.to_owned(), prompt.to_owned()));
        (self.handler)(vendor, prompt)
    }
}

struct HashEmbedder;

impl Embedder for HashEmbedder {
    fn recipe(&self) -> &str {
        "test-embed:1"
    }

    fn embed(&self, texts: &[&str], _kind: EmbedKind) -> Result<Vec<Vec<f32>>, WeftonError> {
        Ok(texts
            .iter()
            .map(|t| {
                if t.contains("freshvecword") {
                    vec![0.0, 1.0, 0.0, 0.0]
                } else {
                    vec![1.0, 0.0, 0.0, 0.0]
                }
            })
            .collect())
    }
}

fn simple_tokenize(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
}

fn seed(conn: &Connection, path: &str, hash: &str, pages: &[(u32, &str, &str)]) {
    conn.execute(
        "INSERT OR REPLACE INTO files(path, content_hash, size, mtime_ns) VALUES (?1, ?2, 100, 1)",
        params![path, hash],
    )
    .unwrap();
    conn.execute("DELETE FROM chunks WHERE path=?1", params![path])
        .unwrap();
    for (ord, (page, reason, text)) in pages.iter().enumerate() {
        let meta = json!({"page": page, "needs_tier2": true, "tier2_reason": reason}).to_string();
        conn.execute(
            "INSERT INTO chunks(path, ord, heading_path, line_start, line_end, content_hash, text, meta) \
             VALUES (?1, ?2, ?3, 1, 1, ?4, ?5, ?6)",
            params![
                path,
                ord as i64,
                format!("p.{page}"),
                hash_bytes(format!("{page}:{text}").as_bytes()),
                text,
                meta
            ],
        )
        .unwrap();
    }
}

#[test]
fn stale_on_disk_sha256_mismatch_skips_render_and_vendor_call() {
    let tmp = tempfile::tempdir().unwrap();
    let pdf_path = tmp.path().join("report.pdf");
    let orig_bytes = b"%PDF-1.4 original bytes";
    let orig_hash = hash_bytes(orig_bytes);
    std::fs::write(&pdf_path, b"%PDF-1.4 newer bytes on disk").unwrap();

    let conn = Connection::open(tmp.path().join("library.db")).unwrap();
    conn.execute_batch(DDL).unwrap();
    seed(&conn, "report.pdf", &orig_hash, &[(1, "scan", "raw")]);

    let rt = CountingRuntime::new(|_, _| panic!("must not call vendor for stale file"));
    let summary = run_tier2_pass(
        &writer(&conn),
        tmp.path(),
        &ShadeRenderer {
            shades: Arc::new(Mutex::new(BTreeMap::new())),
        },
        &rt,
        &QuotaFn(Box::new(|_| Some(80.0))),
        &Tier2Config::default(),
    )
    .unwrap();
    assert!(rt.calls().is_empty());
    assert!(summary.vendors.is_empty());
}

#[test]
fn all_vendors_unknown_leaves_pending_with_one_notice() {
    let tmp = tempfile::tempdir().unwrap();
    let conn = Connection::open(tmp.path().join("library.db")).unwrap();
    conn.execute_batch(DDL).unwrap();
    seed(&conn, "u.pdf", "uh1", &[(1, "scan", "raw")]);

    let rt = CountingRuntime::new(|_, _| panic!("must not call vendor when quota unknown"));
    let summary = run_tier2_pass(
        &writer(&conn),
        tmp.path(),
        &ShadeRenderer {
            shades: Arc::new(Mutex::new(BTreeMap::new())),
        },
        &rt,
        &QuotaFn(Box::new(|_| None)),
        &Tier2Config::default(),
    )
    .unwrap();
    assert_eq!(summary.notices, vec!["tier2_paused:openai.codex:unknown"]);
    let status: String = conn
        .query_row(
            "SELECT status FROM tier2_pages WHERE path='u.pdf'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(status, "pending");
}

#[test]
fn single_tile_scan_unreadable_marks_failed_and_keeps_tier0() {
    let tmp = tempfile::tempdir().unwrap();
    let conn = Connection::open(tmp.path().join("library.db")).unwrap();
    conn.execute_batch(DDL).unwrap();
    seed(&conn, "one.pdf", "oh1", &[(1, "scan", "preserve me")]);

    let rt = CountingRuntime::new(|_, _| {
        Ok(Tier2Reply {
            text: "=== tile 1 ===\n[?]\n".into(),
            tokens_in: 50,
            tokens_out: 5,
        })
    });
    let summary = run_tier2_pass(
        &writer(&conn),
        tmp.path(),
        &ShadeRenderer {
            shades: Arc::new(Mutex::new(BTreeMap::new())),
        },
        &rt,
        &QuotaFn(Box::new(|_| Some(80.0))),
        &Tier2Config::default(),
    )
    .unwrap();
    assert_eq!(summary.vendors[VENDOR_CODEX].failed, 1);
    assert_eq!(summary.vendors[VENDOR_CODEX].done, 0);
    let text: String = conn
        .query_row("SELECT text FROM chunks WHERE path='one.pdf'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(text, "preserve me");
}

#[test]
fn mid_pass_verifier_quota_drop_caches_primary_and_resumes_without_resending_primary() {
    let tmp = tempfile::tempdir().unwrap();
    let conn = Connection::open(tmp.path().join("library.db")).unwrap();
    conn.execute_batch(DDL).unwrap();
    seed(&conn, "tbl.pdf", "th1", &[(1, "hard-table", "raw table")]);

    let codex_calls = Arc::new(AtomicUsize::new(0));
    let muse_calls = Arc::new(AtomicUsize::new(0));
    let codex_for_quota = codex_calls.clone();
    let quota_pass1 = QuotaFn(Box::new(move |v| match v {
        VENDOR_CODEX => Some(80.0),
        VENDOR_MUSE => {
            if codex_for_quota.load(Ordering::SeqCst) == 0 {
                Some(80.0)
            } else {
                Some(3.0)
            }
        }
        _ => None,
    }));
    let c1 = codex_calls.clone();
    let m1 = muse_calls.clone();
    let rt = CountingRuntime::new(move |vendor, _| {
        if vendor == VENDOR_CODEX {
            c1.fetch_add(1, Ordering::SeqCst);
        } else {
            m1.fetch_add(1, Ordering::SeqCst);
        }
        Ok(Tier2Reply {
            text: "=== tile 1 ===\n| Metric | Value |\n| --- | --- |\n| Rev | 100 |\n".into(),
            tokens_in: 100,
            tokens_out: 25,
        })
    });

    let p1 = run_tier2_pass(
        &writer(&conn),
        tmp.path(),
        &ShadeRenderer {
            shades: Arc::new(Mutex::new(BTreeMap::new())),
        },
        &rt,
        &quota_pass1,
        &Tier2Config::default(),
    )
    .unwrap();
    assert_eq!(codex_calls.load(Ordering::SeqCst), 1);
    assert_eq!(muse_calls.load(Ordering::SeqCst), 0);
    assert!(p1.notices.iter().any(|n| n == "tier2_paused:meta.muse:3.0"));

    let p2 = run_tier2_pass(
        &writer(&conn),
        tmp.path(),
        &ShadeRenderer {
            shades: Arc::new(Mutex::new(BTreeMap::new())),
        },
        &rt,
        &QuotaFn(Box::new(|_| Some(80.0))),
        &Tier2Config::default(),
    )
    .unwrap();
    assert_eq!(
        codex_calls.load(Ordering::SeqCst),
        1,
        "cached primary reading must resume without resending primary"
    );
    assert_eq!(muse_calls.load(Ordering::SeqCst), 1);
    assert_eq!(p2.vendors[VENDOR_CODEX].done, 1);
}

#[test]
fn run_tier2_pass_with_sync_updates_fts5_tantivy_and_vectors_immediately() {
    let tmp = tempfile::tempdir().unwrap();
    let tantivy_dir = tmp.path().join("tantivy");
    let conn = Connection::open(tmp.path().join("library.db")).unwrap();
    conn.execute_batch(DDL).unwrap();
    seed(&conn, "sync.pdf", "sh1", &[(1, "scan", "oldsyncword")]);

    let fts = Fts5Backend::new(simple_tokenize);
    let tantivy = TantivyBackend::new(&tantivy_dir, simple_tokenize);
    fts.sync(&writer(&conn)).unwrap();
    tantivy.sync(&writer(&conn)).unwrap();
    embed_missing(&writer(&conn), &HashEmbedder, usize::MAX).unwrap();

    let rt = CountingRuntime::new(|_, _| {
        Ok(Tier2Reply {
            text: "=== tile 1 ===\nfreshvecword recovered".into(),
            tokens_in: 60,
            tokens_out: 15,
        })
    });
    let targets = Tier2SyncTargets {
        keyword: Some(&fts),
        embedder: Some(&HashEmbedder),
        tantivy_dir: Some(&tantivy_dir),
        data_dir: None,
    };
    run_tier2_pass_with_sync(
        &writer(&conn),
        tmp.path(),
        &ShadeRenderer {
            shades: Arc::new(Mutex::new(BTreeMap::new())),
        },
        &rt,
        &QuotaFn(Box::new(|_| Some(80.0))),
        &Tier2Config::default(),
        &targets,
    )
    .unwrap();

    assert_eq!(fts.search(&conn, "freshvecword", 5).unwrap().len(), 1);
    assert_eq!(fts.search(&conn, "oldsyncword", 5).unwrap().len(), 0);
    assert_eq!(tantivy.search(&conn, "freshvecword", 5).unwrap().len(), 1);
    assert_eq!(tantivy.search(&conn, "oldsyncword", 5).unwrap().len(), 0);

    let vec_idx = VectorIndex::load(&conn).unwrap();
    let vec_hits = vec_idx.search(&[0.0, 1.0, 0.0, 0.0], 5);
    assert_eq!(vec_hits.len(), 1);
    assert!(vec_hits[0].1 > 0.99);
}

#[test]
fn pure_scan_single_page_edit_uses_render_hash_and_missing_pdfium_resumes() {
    let tmp = tempfile::tempdir().unwrap();
    let conn = Connection::open(tmp.path().join("library.db")).unwrap();
    conn.execute_batch(DDL).unwrap();
    seed(
        &conn,
        "pure.pdf",
        "ph1",
        &[(1, "scan", ""), (2, "scan", "")],
    );

    let shades = Arc::new(Mutex::new(BTreeMap::from([(1u32, 10u8), (2u32, 20u8)])));
    let renderer = ShadeRenderer {
        shades: shades.clone(),
    };
    let rt = CountingRuntime::new(|_, prompt| {
        let text = if prompt.contains("Read all 2") {
            "=== tile 1 ===\nscan p1\n=== tile 2 ===\nscan p2\n".into()
        } else {
            "=== tile 1 ===\nscan p2 updated\n".into()
        };
        Ok(Tier2Reply {
            text,
            tokens_in: 50,
            tokens_out: 20,
        })
    });

    struct MissingPdfium;
    impl PageRenderer for MissingPdfium {
        fn render_page(&self, _: &Path, _: u32, _: u32) -> Result<Vec<u8>, WeftonError> {
            Err(pdfium_unavailable_error("PDFium native library not found"))
        }
    }

    for _ in 0..2 {
        let s = run_tier2_pass(
            &writer(&conn),
            tmp.path(),
            &MissingPdfium,
            &rt,
            &QuotaFn(Box::new(|_| Some(80.0))),
            &Tier2Config::default(),
        )
        .unwrap();
        assert!(s.notices.contains(&"pdfium_unavailable".to_owned()));
        assert!(s.error.as_deref().unwrap_or("").contains("PDFium"));
    }

    let resumed = run_tier2_pass(
        &writer(&conn),
        tmp.path(),
        &renderer,
        &rt,
        &QuotaFn(Box::new(|_| Some(80.0))),
        &Tier2Config::default(),
    )
    .unwrap();
    assert_eq!(resumed.vendors[VENDOR_CODEX].done, 2);

    shades.lock().unwrap().insert(2, 99);
    seed(
        &conn,
        "pure.pdf",
        "ph2",
        &[(1, "scan", ""), (2, "scan", "")],
    );
    let before = rt.calls().len();
    run_tier2_pass(
        &writer(&conn),
        tmp.path(),
        &renderer,
        &rt,
        &QuotaFn(Box::new(|_| Some(80.0))),
        &Tier2Config::default(),
    )
    .unwrap();
    let new_calls = &rt.calls()[before..];
    assert_eq!(new_calls.len(), 1);
    assert!(new_calls[0].1.contains("Read all 1"));
}

#[test]
fn index_lock_prevents_concurrent_tier2_writer() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let lib_dir = data.join("libraries").join("locked");
    std::fs::create_dir_all(&lib_dir).unwrap();
    let conn = Connection::open(lib_dir.join("library.db")).unwrap();
    conn.execute_batch(DDL).unwrap();
    seed(&conn, "l.pdf", "lh1", &[(1, "scan", "raw")]);
    drop(conn);

    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lib_dir.join("index.lock"))
        .unwrap();
    lock.try_lock().unwrap();

    let err = run_library_tier2_if_needed(
        &data,
        "locked",
        tmp.path(),
        &ShadeRenderer {
            shades: Arc::new(Mutex::new(BTreeMap::new())),
        },
        &CountingRuntime::new(|_, _| unreachable!()),
        &QuotaFn(Box::new(|_| Some(80.0))),
        &Tier2Config::default(),
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
}

#[test]
fn verify_handles_merged_superheaders_gfm_subheaders_single_col_and_unreadable_cells() {
    let merged = "| Metric | 2024 | | 2025 | |\n| | Q1 | Q2 | Q1 | Q2 |\n| --- | --- | --- | --- | --- |\n| Rev | 10 | 20 | 30 | 40 |";
    let repeated = "| Metric | 2024 | 2024 | 2025 | 2025 |\n| | Q1 | Q2 | Q1 | Q2 |\n| --- | --- | --- | --- | --- |\n| Rev | 10 | 20 | 30 | 40 |";
    assert!(verify::tables_agree(merged, repeated));

    let gfm_sub_a =
        "| Metric | 2024 | 2025 |\n| --- | --- | --- |\n| | Q1 | Q1 |\n| Rev | 10 | 20 |";
    let gfm_sub_b =
        "| Metric | 2024 | 2025 |\n| --- | --- | --- |\n| | Q1 | Q1 |\n| Rev | 11 | 20 |";
    assert!(!verify::tables_agree(gfm_sub_a, gfm_sub_b));

    assert!(verify::tables_agree(
        "| K | V\n| --- | ---\n| A | 10",
        "| K | V |\n| --- | --- |\n| A | 10 |"
    ));
    assert!(!verify::tables_agree(
        "| Val |\n| --- |\n| 10 |",
        "| Val |\n| --- |\n| 11 |"
    ));
    assert!(!verify::tables_agree(
        "| K | V |\n| --- | --- |\n| A | [?] |",
        "| K | V |\n| --- | --- |\n| A | [?] |"
    ));
}

#[cfg(feature = "pdf")]
#[test]
fn round4_index_scan_reuses_only_matching_render() {
    index_edit("")
}

#[cfg(feature = "pdf")]
#[test]
fn round4_index_visual_edit_invalidates_nonempty_reading() {
    index_edit("BT /F1 12 Tf 72 720 Td (Label) Tj ET")
}

#[cfg(feature = "pdf")]
fn index_edit(label: &str) {
    fn make_pdf(streams: &[&str]) -> Vec<u8> {
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = vec![0usize];
        let mut obj = |n: usize, body: &str| {
            offsets.push(out.len());
            out.extend_from_slice(format!("{n} 0 obj\n{body}\nendobj\n").as_bytes());
        };
        let kids: Vec<String> = (0..streams.len())
            .map(|i| format!("{} 0 R", 4 + i * 2))
            .collect();
        obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
        obj(
            2,
            &format!(
                "<< /Type /Pages /Kids [{}] /Count {} >>",
                kids.join(" "),
                streams.len()
            ),
        );
        obj(3, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
        for (i, stream) in streams.iter().enumerate() {
            let page_id = 4 + i * 2;
            let content_id = page_id + 1;
            obj(
                page_id,
                &format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>"
                ),
            );
            obj(
                content_id,
                &format!(
                    "<< /Length {} >>\nstream\n{stream}\nendstream",
                    stream.len()
                ),
            );
        }
        let xref = out.len();
        out.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len()).as_bytes(),
        );
        for off in &offsets[1..] {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                offsets.len()
            )
            .as_bytes(),
        );
        out
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("docs");
    let data = tmp.path().join("data");
    std::fs::create_dir(&root).unwrap();
    let registry = crate::Registry::new(data.clone());
    registry
        .add(crate::AddRequest {
            root: root.clone(),
            scope: "global".into(),
            id: Some("docs".into()),
            include: vec![],
            exclude: vec![],
        })
        .unwrap();
    let write = |width| {
        std::fs::write(
            root.join("scan.pdf"),
            make_pdf(&[
                "10 10 10 10 re f",
                &format!("{label} 10 10 {width} 10 re f"),
            ]),
        )
        .unwrap();
        registry.index("docs").unwrap();
    };
    write(10);
    let path = data.join("libraries/docs/library.db");
    let shades = Arc::new(Mutex::new(BTreeMap::from([(1, 10), (2, 20)])));
    let renderer = ShadeRenderer {
        shades: shades.clone(),
    };
    let runtime = CountingRuntime::new(|_, prompt| {
        Ok(Tier2Reply {
            text: if prompt.contains("Read all 2") {
                "=== tile 1 ===\nunchanged\n=== tile 2 ===\nobsolete\n"
            } else {
                "=== tile 1 ===\nupdated\n"
            }
            .into(),
            tokens_in: 5,
            tokens_out: 2,
        })
    });
    let pass = || {
        run_tier2_pass(
            &writer(&Connection::open(&path).unwrap()),
            &root,
            &renderer,
            &runtime,
            &QuotaFn(Box::new(|_| Some(80.0))),
            &Tier2Config::default(),
        )
        .unwrap()
    };
    let count = |sql: &str| {
        Connection::open(&path)
            .unwrap()
            .query_row(sql, [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    if !label.is_empty() {
        assert_eq!(
            count("SELECT count(*) FROM chunks WHERE text LIKE '%Label%'"),
            1
        );
    }
    assert_eq!(pass().vendors[VENDOR_CODEX].done, 2);
    assert_eq!(
        count("SELECT count(*) FROM chunks WHERE text LIKE '%obsolete%'"),
        1
    );
    Connection::open(&path)
        .unwrap()
        .execute("UPDATE tier2_pages SET verified=1 WHERE page=2", [])
        .unwrap();
    shades.lock().unwrap().insert(2, 99);
    write(200);
    assert_eq!(
        count("SELECT count(*) FROM tier2_pages WHERE verified!=0"),
        0
    );
    assert_eq!(
        count("SELECT count(*) FROM chunks WHERE text LIKE '%obsolete%'"),
        0
    );
    assert_eq!(
        count("SELECT count(*) FROM tier2_pages WHERE status='pending'"),
        2
    );
    registry.index("docs").unwrap();
    pass();
    assert_eq!(count("SELECT count(*) FROM tier2_render_candidates"), 0);
    let calls = runtime.calls();
    assert_eq!(calls.len(), 2);
    assert!(calls[1].1.contains("Read all 1"), "{calls:?}");
    assert_eq!(
        count("SELECT count(*) FROM chunks WHERE text LIKE '%unchanged%' OR text LIKE '%updated%'"),
        2
    );
}

#[test]
fn tier2_rewrite_writes_fts_rows_in_its_transaction() {
    use super::mutate::{PageOutcome, replace_page_chunks_and_mark_done};
    use super::store::{WorkItem, ensure_schema};
    use crate::ingest::pdf_detect::Tier2Reason;

    let tmp = tempfile::tempdir().unwrap();
    let conn = Connection::open(tmp.path().join("library.db")).unwrap();
    conn.execute_batch(DDL).unwrap();
    ensure_schema(&writer(&conn)).unwrap();
    let file_hash = hash_bytes(b"pdf-bytes");
    seed(&conn, "doc.pdf", &file_hash, &[(1, "scan", "raw")]);
    Fts5Backend::new(simple_tokenize)
        .sync(&writer(&conn))
        .unwrap();
    conn.execute(
        "INSERT INTO tier2_pages(path, page, file_hash, reason, status, updated_ns) VALUES ('doc.pdf', 1, ?1, 'scan', 'pending', 0)",
        params![&file_hash],
    )
    .unwrap();
    let item = WorkItem {
        path: "doc.pdf".to_string(),
        page: 1,
        file_hash: file_hash.clone(),
        reason: Tier2Reason::Scan,
        page_hash: String::new(),
        cached_vendor: None,
        cached_reading: None,
    };
    let outcome = PageOutcome {
        vendor: "codex",
        reading: "tier2reading uniqueword",
        verified: true,
        verify_vendor: None,
        verify_reading: None,
        tokens_in: 1,
        tokens_out: 1,
        render_hash: "",
    };
    let status =
        replace_page_chunks_and_mark_done(&writer(&conn), &item, &outcome, Some(simple_tokenize))
            .unwrap();
    assert_eq!(status, super::mutate::ApplyStatus::Applied);
    // No sync ran after the rewrite: its own transaction indexed the new
    // chunks in the existing index, so the reading is searchable at once.
    let gap = crate::keyword::fts_gap_counts(&conn).unwrap();
    assert_eq!(gap, Some((0, 0)), "tier2 chunks land indexed: {gap:?}");
    let hits = Fts5Backend::new(simple_tokenize)
        .search(&conn, "uniqueword", 10)
        .unwrap();
    assert_eq!(hits.len(), 1, "the tier2 reading is searchable: {hits:?}");
}

#[test]
fn tier2_rewrite_marks_the_tantivy_index_unbuilt_in_its_transaction() {
    use super::mutate::{PageOutcome, replace_page_chunks_and_mark_done};
    use super::store::{WorkItem, ensure_schema};
    use crate::ingest::pdf_detect::Tier2Reason;

    let tmp = tempfile::tempdir().unwrap();
    let conn = Connection::open(tmp.path().join("library.db")).unwrap();
    conn.execute_batch(DDL).unwrap();
    ensure_schema(&writer(&conn)).unwrap();
    let file_hash = hash_bytes(b"pdf-bytes");
    seed(&conn, "doc.pdf", &file_hash, &[(1, "scan", "raw")]);
    conn.execute(
        "INSERT INTO tier2_pages(path, page, file_hash, reason, status, updated_ns) VALUES ('doc.pdf', 1, ?1, 'scan', 'pending', 0)",
        params![&file_hash],
    )
    .unwrap();
    let tantivy = TantivyBackend::new(tmp.path().join("tantivy"), simple_tokenize);
    tantivy.sync(&writer(&conn)).unwrap();
    let item = WorkItem {
        path: "doc.pdf".to_string(),
        page: 1,
        file_hash: file_hash.clone(),
        reason: Tier2Reason::Scan,
        page_hash: String::new(),
        cached_vendor: None,
        cached_reading: None,
    };
    let outcome = PageOutcome {
        vendor: "codex",
        reading: "tier2reading uniqueword",
        verified: true,
        verify_vendor: None,
        verify_reading: None,
        tokens_in: 1,
        tokens_out: 1,
        render_hash: "",
    };
    replace_page_chunks_and_mark_done(&writer(&conn), &item, &outcome, Some(simple_tokenize))
        .unwrap();
    // Stopped here: the old index has as many rows as the chunk table, so
    // only the missing marker tells a search that it is out of date.
    assert_eq!(tantivy.live_doc_count().unwrap(), Some(1));
    assert!(tantivy.search(&conn, "uniqueword", 10).unwrap().is_empty());
    let marked: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_parts WHERE part=?1)",
            [crate::keyword::TANTIVY_SCHEMA_PART],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        !marked,
        "a stop here must not leave a stale index marked as built"
    );
}
