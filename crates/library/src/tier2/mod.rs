pub mod mosaic;
mod mutate;
mod runner;
mod store;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_extra;
mod v3;
pub mod verify;

use crate::embed::Embedder;
use crate::error;
use crate::ingest::pdf_detect::PageRenderer;
use crate::keyword::KeywordBackend;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_storage::st_store::LibraryDb;

pub use store::{ReconcileOutcome, ensure_schema, reconcile_tier0_tx, sync_pending_from_chunks};

pub const SCHEMA_PART: &str = "tier2:1";
pub const DEFAULT_QUOTA_FLOOR_PERCENT: f64 = 5.0;
pub const DEFAULT_PACKET_DEADLINE: Duration = Duration::from_secs(120);
pub const CODEX_TABLE_K: usize = 6;
pub const CODEX_LONG_SIDE: u32 = 2048;
pub const MUSE_TABLE_K: usize = 12;
pub const MUSE_LONG_SIDE: u32 = 3072;
pub const CODEX_SCAN_K: usize = 4;
pub const RENDER_DPI: u32 = 150;

pub const VENDOR_CODEX: &str = "openai.codex";
pub const VENDOR_MUSE: &str = "meta.muse";

pub(super) fn db_err(e: impl std::fmt::Display) -> WeftonError {
    error(ErrorCode::IoError, e.to_string())
}

pub(super) fn now_ns() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_nanos()
        .min(i64::MAX as u128) as i64
}

pub(super) fn hash_bytes(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tier2Reply {
    pub text: String,
    pub tokens_in: u64,
    pub tokens_out: u64,
}

/// Detail key on a `Tier2Runtime::read` error: send nothing more in this run
/// and leave the unread pages waiting (not failed).
pub const TIER2_STOP: &str = "tier2_stop";

/// The reason to stop, when the error carries one.
#[must_use]
pub fn stop_notice(error: &WeftonError) -> Option<String> {
    match error.details.get(TIER2_STOP) {
        Some(wefton_foundation::core_error::JsonValue::String(reason)) => Some(reason.clone()),
        _ => None,
    }
}

pub trait Tier2Runtime: Send + Sync {
    /// Called once before the first send, with the number of pages that wait
    /// for a model. Each page takes at most two turns.
    fn plan(&self, _pages: usize) {}
    fn read(
        &self,
        vendor: &str,
        png: &[u8],
        prompt: &str,
        deadline: Duration,
    ) -> Result<Tier2Reply, WeftonError>;
}

pub trait QuotaProbe: Send + Sync {
    fn remaining_percent(&self, vendor: &str) -> Option<f64>;
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VendorTier2Stats {
    pub sent: usize,
    pub done: usize,
    pub disagree: usize,
    pub failed: usize,
    pub pending: usize,
    pub tokens_in: u64,
    pub tokens_out: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tier2PassSummary {
    pub vendors: BTreeMap<String, VendorTier2Stats>,
    pub notices: Vec<String>,
    pub error: Option<String>,
}

impl Tier2PassSummary {
    pub fn with_error(notice: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            vendors: BTreeMap::new(),
            notices: vec![notice.into()],
            error: Some(message.into()),
        }
    }

    pub fn json(&self) -> Value {
        let mut vendors = serde_json::Map::new();
        for (k, s) in &self.vendors {
            vendors.insert(
                k.clone(),
                json!({
                    "sent": s.sent,
                    "done": s.done,
                    "disagree": s.disagree,
                    "failed": s.failed,
                    "pending": s.pending,
                    "tokens_in": s.tokens_in,
                    "tokens_out": s.tokens_out,
                }),
            );
        }
        let mut out = serde_json::Map::new();
        out.insert("vendors".into(), Value::Object(vendors));
        out.insert("notices".into(), json!(self.notices));
        if let Some(err) = &self.error {
            out.insert("error".into(), json!(err));
        }
        Value::Object(out)
    }
}

#[derive(Clone, Debug)]
pub struct Tier2Config {
    pub quota_floor_percent: f64,
    pub primary_vendor: String,
    pub deadline: Duration,
    /// Machine-wide `model_turns_per_run` from `config/find.json`, used
    /// when the library's project sets no
    /// `limits.library.model_turns_per_run` of its own.
    pub model_turns_per_run: Option<u64>,
}

impl Default for Tier2Config {
    fn default() -> Self {
        Self {
            quota_floor_percent: DEFAULT_QUOTA_FLOOR_PERCENT,
            primary_vendor: VENDOR_CODEX.to_owned(),
            deadline: DEFAULT_PACKET_DEADLINE,
            model_turns_per_run: None,
        }
    }
}

#[derive(Default)]
pub struct Tier2SyncTargets<'a> {
    pub keyword: Option<&'a dyn KeywordBackend>,
    pub embedder: Option<&'a dyn Embedder>,
    pub tantivy_dir: Option<&'a Path>,
    pub data_dir: Option<&'a Path>,
}

pub fn run_tier2_pass(
    conn: &LibraryDb,
    library_root: &Path,
    renderer: &dyn PageRenderer,
    runtime: &dyn Tier2Runtime,
    quota: &dyn QuotaProbe,
    config: &Tier2Config,
) -> Result<Tier2PassSummary, WeftonError> {
    runner::run_tier2_pass_inner(
        conn,
        library_root,
        renderer,
        runtime,
        quota,
        config,
        &Tier2SyncTargets::default(),
    )
}

pub fn run_tier2_pass_with_sync(
    conn: &LibraryDb,
    library_root: &Path,
    renderer: &dyn PageRenderer,
    runtime: &dyn Tier2Runtime,
    quota: &dyn QuotaProbe,
    config: &Tier2Config,
    sync_targets: &Tier2SyncTargets<'_>,
) -> Result<Tier2PassSummary, WeftonError> {
    runner::run_tier2_pass_inner(
        conn,
        library_root,
        renderer,
        runtime,
        quota,
        config,
        sync_targets,
    )
}

pub fn run_library_tier2_if_needed(
    data_dir: &Path,
    library_id: &str,
    library_root: &Path,
    renderer: &dyn PageRenderer,
    runtime: &dyn Tier2Runtime,
    quota: &dyn QuotaProbe,
    cfg: &Tier2Config,
) -> Result<Option<Tier2PassSummary>, WeftonError> {
    run_library_tier2_if_needed_with_sync(
        data_dir,
        library_id,
        library_root,
        renderer,
        runtime,
        quota,
        cfg,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn run_library_tier2_if_needed_with_sync(
    data_dir: &Path,
    library_id: &str,
    library_root: &Path,
    renderer: &dyn PageRenderer,
    runtime: &dyn Tier2Runtime,
    quota: &dyn QuotaProbe,
    cfg: &Tier2Config,
    keyword: Option<&dyn KeywordBackend>,
    embedder: Option<&dyn Embedder>,
) -> Result<Option<Tier2PassSummary>, WeftonError> {
    run_library_tier2_if_needed_inner(
        data_dir,
        library_id,
        library_root,
        renderer,
        runtime,
        quota,
        cfg,
        keyword,
        embedder,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn run_library_tier2_if_needed_with_sync_locked(
    data_dir: &Path,
    library_id: &str,
    library_root: &Path,
    renderer: &dyn PageRenderer,
    runtime: &dyn Tier2Runtime,
    quota: &dyn QuotaProbe,
    cfg: &Tier2Config,
    keyword: Option<&dyn KeywordBackend>,
    embedder: Option<&dyn Embedder>,
    lock: &crate::ingest::IndexLock,
) -> Result<Option<Tier2PassSummary>, WeftonError> {
    run_library_tier2_if_needed_inner(
        data_dir,
        library_id,
        library_root,
        renderer,
        runtime,
        quota,
        cfg,
        keyword,
        embedder,
        Some(lock),
    )
}

#[allow(clippy::too_many_arguments)]
fn run_library_tier2_if_needed_inner(
    data_dir: &Path,
    library_id: &str,
    library_root: &Path,
    renderer: &dyn PageRenderer,
    runtime: &dyn Tier2Runtime,
    quota: &dyn QuotaProbe,
    cfg: &Tier2Config,
    keyword: Option<&dyn KeywordBackend>,
    embedder: Option<&dyn Embedder>,
    held_lock: Option<&crate::ingest::IndexLock>,
) -> Result<Option<Tier2PassSummary>, WeftonError> {
    if let Some(lock) = held_lock
        && lock.library_id() != library_id
    {
        return Err(error(
            ErrorCode::InvalidInput,
            "index lock does not match library id",
        ));
    }
    let lib_dir = data_dir.join("libraries").join(library_id);
    let db_path = lib_dir.join("library.db");
    if !db_path.is_file() {
        return Ok(None);
    }
    let _owned_lock = if held_lock.is_none() {
        Some(crate::ingest::acquire_index_lock(
            &lib_dir,
            library_id,
            crate::ingest::INDEX_LOCK_WAIT,
        )?)
    } else {
        None
    };
    let Some(conn) =
        wefton_storage::st_store::open_library_db_write(&lib_dir, Duration::from_secs(5), false)?
    else {
        return Ok(None);
    };
    if !store::has_table(&conn, "chunks")? {
        return Ok(None);
    }
    let flagged_count: i64 = conn
        .query_row(
            "SELECT count(*) FROM chunks WHERE meta LIKE '%\"needs_tier2\":true%'",
            [],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    let existing_tier2_rows: i64 = if store::has_table(&conn, "tier2_pages")? {
        conn.query_row("SELECT count(*) FROM tier2_pages", [], |r| r.get(0))
            .map_err(db_err)?
    } else {
        0
    };
    if flagged_count == 0 && existing_tier2_rows == 0 {
        return Ok(None);
    }
    let tantivy_dir = lib_dir.join("tantivy");
    let targets = Tier2SyncTargets {
        keyword,
        embedder,
        tantivy_dir: Some(&tantivy_dir),
        data_dir: Some(data_dir),
    };
    let summary =
        run_tier2_pass_with_sync(&conn, library_root, renderer, runtime, quota, cfg, &targets)?;
    if summary.vendors.is_empty() && summary.notices.is_empty() && summary.error.is_none() {
        Ok(None)
    } else {
        Ok(Some(summary))
    }
}
