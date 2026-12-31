//! ACCEPTANCE:
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use rusqlite::{Connection, params};
use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_library::ingest::pdf_detect::PageRenderer;
use wefton_library::tier2::verify::tables_agree;
use wefton_library::tier2::{
    QuotaProbe, Tier2Config, Tier2Reply, Tier2Runtime, VENDOR_CODEX, VENDOR_MUSE, run_tier2_pass,
};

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

fn sample_png() -> Vec<u8> {
    let img = RgbaImage::from_pixel(64, 64, Rgba([240, 240, 250, 255]));
    let mut buf = Vec::new();
    DynamicImage::ImageRgba8(img)
        .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
        .unwrap();
    buf
}

struct SolidPageRenderer;
impl PageRenderer for SolidPageRenderer {
    fn render_page(&self, _pdf: &Path, _page: u32, dpi: u32) -> Result<Vec<u8>, WeftonError> {
        assert_eq!(dpi, 150);
        Ok(sample_png())
    }
}

struct FixedQuota {
    levels: BTreeMap<String, Option<f64>>,
}

impl FixedQuota {
    fn both_ok() -> Self {
        Self {
            levels: BTreeMap::from([
                (VENDOR_CODEX.to_owned(), Some(80.0)),
                (VENDOR_MUSE.to_owned(), Some(80.0)),
            ]),
        }
    }
}

impl QuotaProbe for FixedQuota {
    fn remaining_percent(&self, vendor: &str) -> Option<f64> {
        self.levels.get(vendor).copied().flatten()
    }
}

struct PacketCall {
    vendor: String,
    png_len: usize,
    prompt: String,
}

type ReplyHandler = Box<dyn Fn(&str, &[u8], &str) -> Result<Tier2Reply, WeftonError> + Send + Sync>;

struct ScriptedRuntime {
    calls: Mutex<Vec<PacketCall>>,
    handler: ReplyHandler,
}

impl ScriptedRuntime {
    fn new(
        f: impl Fn(&str, &[u8], &str) -> Result<Tier2Reply, WeftonError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            handler: Box::new(f),
        }
    }

    fn calls(&self) -> Vec<(String, usize, String)> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|c| (c.vendor.clone(), c.png_len, c.prompt.clone()))
            .collect()
    }
}

impl Tier2Runtime for ScriptedRuntime {
    fn read(
        &self,
        vendor: &str,
        png: &[u8],
        prompt: &str,
        _deadline: Duration,
    ) -> Result<Tier2Reply, WeftonError> {
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "must be PNG bytes");
        self.calls.lock().unwrap().push(PacketCall {
            vendor: vendor.to_owned(),
            png_len: png.len(),
            prompt: prompt.to_owned(),
        });
        (self.handler)(vendor, png, prompt)
    }
}

fn seed_pages(conn: &Connection, path: &str, hash: &str, count: usize, reason: &str) {
    conn.execute(
        "INSERT OR REPLACE INTO files(path, content_hash, size, mtime_ns) VALUES (?1, ?2, 100, 1)",
        params![path, hash],
    )
    .unwrap();
    for p in 1..=count {
        let meta = serde_json::json!({
            "page": p,
            "needs_tier2": true,
            "tier2_reason": reason,
        })
        .to_string();
        conn.execute(
            "INSERT INTO chunks(path, ord, heading_path, line_start, line_end, content_hash, text, meta) \
             VALUES (?1, ?2, ?3, 1, 1, ?4, ?5, ?6)",
            params![
                path,
                p as i64,
                format!("p.{p}"),
                format!("h-{p}"),
                format!("tier0 page {p}"),
                meta,
            ],
        )
        .unwrap();
    }
}

fn tile_count_from_prompt(prompt: &str) -> usize {
    prompt
        .split_whitespace()
        .nth(2)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(1)
}

#[test]
fn codex_seven_tables_mosaics_6_plus_1_v3_agree_and_idempotent_rerun() {
    let tmp = tempfile::tempdir().unwrap();
    let conn = Connection::open(tmp.path().join("library.db")).unwrap();
    conn.execute_batch(DDL).unwrap();
    seed_pages(&conn, "fin.pdf", "hash1", 7, "hard-table");

    let rt = ScriptedRuntime::new(|vendor, _png, prompt| {
        let n = tile_count_from_prompt(prompt);
        let mut text = String::new();
        for i in 1..=n {
            if vendor == VENDOR_CODEX {
                text.push_str(&format!(
                    "=== tile {i} ===\n| Metric | Value |\n| --- | --- |\n| Rev | 1,234 |\n| Delta | −5 |\n"
                ));
            } else {
                text.push_str(&format!(
                    "=== tile {i} ===\n| Metric | Value |\n| --- | --- |\n| Rev | 1234 |\n| Delta | -5 |\n"
                ));
            }
        }
        Ok(Tier2Reply {
            text,
            tokens_in: 1200,
            tokens_out: 300,
        })
    });

    let summary = run_tier2_pass(
        &writer(&conn),
        tmp.path(),
        &SolidPageRenderer,
        &rt,
        &FixedQuota::both_ok(),
        &Tier2Config::default(),
    )
    .unwrap();
    assert_eq!(summary.vendors[VENDOR_CODEX].sent, 2);
    assert_eq!(summary.vendors[VENDOR_CODEX].done, 7);
    assert_eq!(summary.vendors[VENDOR_MUSE].sent, 2);
    let calls = rt.calls();
    assert!(calls[0].2.contains("Read all 6"));
    assert!(calls[2].2.contains("Read all 1"));

    let verified_count: i64 = conn
        .query_row(
            "SELECT count(*) FROM chunks WHERE meta LIKE '%\"verified\":true%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(verified_count, 7);

    let rerun = run_tier2_pass(
        &writer(&conn),
        tmp.path(),
        &SolidPageRenderer,
        &rt,
        &FixedQuota::both_ok(),
        &Tier2Config::default(),
    )
    .unwrap();
    assert!(
        rerun.vendors.is_empty(),
        "unchanged re-index must send 0 packets"
    );
}

#[test]
fn muse_13_tables_mosaics_12_plus_1_and_v3_disagree_keeps_tier0() {
    assert!(tables_agree(
        "| K | V |\n| --- | --- |\n| A | 1,234 |\n| B | −5 |",
        "| K | V |\n| --- | --- |\n| A | 1234 |\n| B | -5 |"
    ));
    assert!(!tables_agree(
        "| K | V |\n| --- | --- |\n| A | 1,234 |",
        "| K | V |\n| --- | --- |\n| A | 1,235 |"
    ));

    let tmp = tempfile::tempdir().unwrap();
    let conn = Connection::open(tmp.path().join("library.db")).unwrap();
    conn.execute_batch(DDL).unwrap();
    seed_pages(&conn, "big.pdf", "h1", 13, "hard-table");

    let rt = ScriptedRuntime::new(|vendor, _png, prompt| {
        let n = tile_count_from_prompt(prompt);
        let mut text = String::new();
        for i in 1..=n {
            let val = if vendor == VENDOR_MUSE {
                "1,234"
            } else {
                "1,235"
            };
            text.push_str(&format!(
                "=== tile {i} ===\n| Metric | Value |\n| --- | --- |\n| Rev | {val} |\n"
            ));
        }
        Ok(Tier2Reply {
            text,
            tokens_in: 1000,
            tokens_out: 200,
        })
    });
    let cfg = Tier2Config {
        primary_vendor: VENDOR_MUSE.to_owned(),
        ..Default::default()
    };
    let summary = run_tier2_pass(
        &writer(&conn),
        tmp.path(),
        &SolidPageRenderer,
        &rt,
        &FixedQuota::both_ok(),
        &cfg,
    )
    .unwrap();
    assert_eq!(summary.vendors[VENDOR_MUSE].sent, 2);
    assert_eq!(summary.vendors[VENDOR_MUSE].disagree, 13);

    let tier0_kept: i64 = conn
        .query_row(
            "SELECT count(*) FROM chunks WHERE text LIKE 'tier0 page %'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(tier0_kept, 13);

    let stored_both: i64 = conn
        .query_row(
            "SELECT count(*) FROM tier2_pages WHERE status='disagree' AND reading IS NOT NULL AND verify_reading IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored_both, 13);
}

#[test]
fn scan_unreadable_retry_missing_tile_and_quota_floor_guard() {
    let tmp = tempfile::tempdir().unwrap();
    let conn = Connection::open(tmp.path().join("library.db")).unwrap();
    conn.execute_batch(DDL).unwrap();
    seed_pages(&conn, "scan.pdf", "sh1", 3, "scan");

    let rt = ScriptedRuntime::new(|_vendor, _png, prompt| {
        let n = tile_count_from_prompt(prompt);
        if n == 1 {
            return Ok(Tier2Reply {
                text: "=== tile 1 ===\nRecovered single-page scan text".into(),
                tokens_in: 400,
                tokens_out: 100,
            });
        }
        Ok(Tier2Reply {
            text: "=== tile 1 ===\nPage one ok\n=== tile 2 ===\n[?]\n".into(),
            tokens_in: 800,
            tokens_out: 150,
        })
    });

    let low_quota = FixedQuota {
        levels: BTreeMap::from([
            (VENDOR_CODEX.to_owned(), Some(4.0)),
            (VENDOR_MUSE.to_owned(), None),
        ]),
    };
    let paused = run_tier2_pass(
        &writer(&conn),
        tmp.path(),
        &SolidPageRenderer,
        &rt,
        &low_quota,
        &Tier2Config::default(),
    )
    .unwrap();
    assert_eq!(paused.notices, vec!["tier2_paused:openai.codex:4.0"]);
    assert!(rt.calls().is_empty(), "quota floor must prevent packets");

    let run = run_tier2_pass(
        &writer(&conn),
        tmp.path(),
        &SolidPageRenderer,
        &rt,
        &FixedQuota::both_ok(),
        &Tier2Config::default(),
    )
    .unwrap();
    assert_eq!(run.vendors[VENDOR_CODEX].done, 2);
    assert_eq!(run.vendors[VENDOR_CODEX].failed, 1);

    let recovered: String = conn
        .query_row(
            "SELECT reading FROM tier2_pages WHERE path='scan.pdf' AND page=2",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(recovered, "Recovered single-page scan text");

    let page3_status: String = conn
        .query_row(
            "SELECT status FROM tier2_pages WHERE path='scan.pdf' AND page=3",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(page3_status, "failed");

    let fail_rt = ScriptedRuntime::new(|_, _, _| {
        Err(WeftonError {
            code: ErrorCode::IoError,
            message: "child crashed mid-packet".into(),
            details: BTreeMap::new(),
        })
    });
    let retry_run = run_tier2_pass(
        &writer(&conn),
        tmp.path(),
        &SolidPageRenderer,
        &fail_rt,
        &FixedQuota::both_ok(),
        &Tier2Config::default(),
    )
    .unwrap();
    assert_eq!(retry_run.vendors[VENDOR_CODEX].failed, 1);

    let after_retry_cap = run_tier2_pass(
        &writer(&conn),
        tmp.path(),
        &SolidPageRenderer,
        &fail_rt,
        &FixedQuota::both_ok(),
        &Tier2Config::default(),
    )
    .unwrap();
    assert!(
        after_retry_cap.vendors.is_empty(),
        "failed page is retried once then stays failed until file_hash changes"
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
