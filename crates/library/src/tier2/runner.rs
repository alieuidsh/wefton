use super::mutate::{ApplyStatus, PageOutcome, mark_failed, replace_page_chunks_and_mark_done};
use super::store::{
    PriorDone, WorkItem, file_hash_still_matches, load_work_items, snapshot_prior_done_renders,
    sync_pending_internal, sync_search_indexes,
};
use super::v3::{run_cached_tables, run_fresh_tables};
use super::{
    CODEX_LONG_SIDE, CODEX_SCAN_K, CODEX_TABLE_K, MUSE_LONG_SIDE, MUSE_TABLE_K, QuotaProbe,
    RENDER_DPI, Tier2Config, Tier2PassSummary, Tier2Runtime, Tier2SyncTargets, VENDOR_CODEX,
    VENDOR_MUSE, hash_bytes, mosaic, stop_notice,
};
use crate::ingest::pdf_detect::{PageRenderer, REASON_PDFIUM_UNAVAILABLE, Tier2Reason};
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_storage::st_store::LibraryDb;

static SNAP_SEQ: AtomicU64 = AtomicU64::new(1);

struct ScratchSnapshot {
    dir: PathBuf,
    file: PathBuf,
}

impl ScratchSnapshot {
    fn create(file_name: &str, bytes: &[u8]) -> Option<Self> {
        let base = std::env::temp_dir();
        let pid = std::process::id();
        for _ in 0..32 {
            let seq = SNAP_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = base.join(format!("wefton-tier2-snap-{pid}-{seq}"));
            if std::fs::create_dir(&dir).is_ok() {
                let file = dir.join(file_name);
                let ok = OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(&file)
                    .and_then(|mut f| f.write_all(bytes))
                    .is_ok();
                if ok {
                    return Some(Self { dir, file });
                }
                let _ = std::fs::remove_dir_all(&dir);
                return None;
            }
        }
        None
    }
}

impl Drop for ScratchSnapshot {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
        let _ = std::fs::remove_dir(&self.dir);
    }
}

pub(super) struct PassState {
    pub summary: Tier2PassSummary,
    pub chunks_mutated: bool,
    pub paused_notice: Option<String>,
    pub pdfium_unavailable_msg: Option<String>,
}

impl PassState {
    pub(super) fn record_pause(&mut self, notice: String) {
        if self.paused_notice.is_none() {
            self.paused_notice = Some(notice);
        }
    }
}

pub(super) struct RenderedTile<'a> {
    pub item: &'a WorkItem,
    pub png: Vec<u8>,
    pub render_hash: String,
}

pub(super) fn format_remaining(rem: Option<f64>) -> String {
    match rem {
        Some(v) => format!("{v:.1}"),
        None => "unknown".to_owned(),
    }
}

pub(super) fn pick_vendor(
    preferred: &str,
    fallback: &str,
    quota: &dyn QuotaProbe,
    floor: f64,
) -> Result<String, String> {
    if let Some(rem) = quota.remaining_percent(preferred)
        && rem >= floor
    {
        return Ok(preferred.to_owned());
    }
    if let Some(rem) = quota.remaining_percent(fallback)
        && rem >= floor
    {
        return Ok(fallback.to_owned());
    }
    let rem_str = format_remaining(quota.remaining_percent(preferred));
    Err(format!("tier2_paused:{preferred}:{rem_str}"))
}

pub(super) fn vendor_quota_ok(
    vendor: &str,
    quota: &dyn QuotaProbe,
    floor: f64,
) -> Result<(), String> {
    if let Some(rem) = quota.remaining_percent(vendor)
        && rem >= floor
    {
        Ok(())
    } else {
        let rem_str = format_remaining(quota.remaining_percent(vendor));
        Err(format!("tier2_paused:{vendor}:{rem_str}"))
    }
}

pub(super) fn secondary_vendor(primary: &str) -> &'static str {
    if primary == VENDOR_CODEX {
        VENDOR_MUSE
    } else {
        VENDOR_CODEX
    }
}

pub(super) fn packet_layout(vendor: &str, reason: Tier2Reason) -> (usize, u32) {
    if reason == Tier2Reason::HardTable {
        if vendor == VENDOR_MUSE {
            (MUSE_TABLE_K, MUSE_LONG_SIDE)
        } else {
            (CODEX_TABLE_K, CODEX_LONG_SIDE)
        }
    } else {
        (CODEX_SCAN_K, CODEX_LONG_SIDE)
    }
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_pdfium_runtime_unavailable(err: &WeftonError) -> bool {
    let reason_matches = matches!(
        err.details.get("reason"),
        Some(JsonValue::String(r)) if r == REASON_PDFIUM_UNAVAILABLE
    );
    if !reason_matches {
        return false;
    }
    let msg = err.message.as_str();
    !msg.contains("cannot load PDF")
        && !msg.contains("cannot open page")
        && !msg.contains("page index")
        && !msg.contains("PDFium render failed")
        && !msg.contains("bitmap decode")
        && !msg.contains("PNG encode")
}

enum RenderOutcome {
    Png(Vec<u8>),
    Stale,
    RuntimeUnavailable(String),
    PageError,
}

fn render_verified_page(
    conn: &LibraryDb,
    library_root: &Path,
    renderer: &dyn PageRenderer,
    item: &WorkItem,
) -> Result<RenderOutcome, WeftonError> {
    if !file_hash_still_matches(conn, &item.path, &item.file_hash)? {
        return Ok(RenderOutcome::Stale);
    }
    let pdf_path = library_root.join(&item.path);
    let _snap;
    let render_path = if pdf_path.is_file() && is_sha256_hex(&item.file_hash) {
        let Ok(bytes) = std::fs::read(&pdf_path) else {
            return Ok(RenderOutcome::Stale);
        };
        if hash_bytes(&bytes) != item.file_hash {
            return Ok(RenderOutcome::Stale);
        }
        let file_name = pdf_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("page.pdf");
        let Some(snap) = ScratchSnapshot::create(file_name, &bytes) else {
            return Ok(RenderOutcome::PageError);
        };
        let path = snap.file.clone();
        _snap = Some(snap);
        path
    } else {
        _snap = None;
        pdf_path
    };
    match renderer.render_page(&render_path, item.page, RENDER_DPI) {
        Ok(png) => Ok(RenderOutcome::Png(png)),
        Err(err) if is_pdfium_runtime_unavailable(&err) => {
            Ok(RenderOutcome::RuntimeUnavailable(err.message))
        }
        Err(_) => Ok(RenderOutcome::PageError),
    }
}

fn push_unique_notice(notices: &mut Vec<String>, notice: String) {
    if !notices.iter().any(|existing| existing == &notice) {
        notices.push(notice);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_batch<'a>(
    conn: &LibraryDb,
    library_root: &Path,
    renderer: &dyn PageRenderer,
    batch: &'a [WorkItem],
    prior_done: &BTreeMap<(String, u32), PriorDone>,
    vendor: &str,
    state: &mut PassState,
    tokenize: Option<crate::keyword::Tokenize>,
) -> Result<(Vec<RenderedTile<'a>>, Option<String>, usize), WeftonError> {
    let mut rendered = Vec::new();
    for (pos, item) in batch.iter().enumerate() {
        match render_verified_page(conn, library_root, renderer, item)? {
            RenderOutcome::Png(png) => {
                let render_hash = hash_bytes(&png);
                if let Some(prior) = prior_done.get(&(item.path.clone(), item.page))
                    && prior.reason == item.reason
                    && prior.page_hash == item.page_hash
                    && prior.render_hash == render_hash
                {
                    let outcome = PageOutcome {
                        vendor: &prior.vendor,
                        reading: &prior.reading,
                        verified: prior.verified,
                        verify_vendor: prior.verify_vendor.as_deref(),
                        verify_reading: prior.verify_reading.as_deref(),
                        tokens_in: 0,
                        tokens_out: 0,
                        render_hash: &render_hash,
                    };
                    if replace_page_chunks_and_mark_done(conn, item, &outcome, tokenize)?
                        == ApplyStatus::Applied
                    {
                        state.chunks_mutated = true;
                    }
                    continue;
                }
                rendered.push(RenderedTile {
                    item,
                    png,
                    render_hash,
                });
            }
            RenderOutcome::Stale => {}
            RenderOutcome::RuntimeUnavailable(msg) => {
                return Ok((rendered, Some(msg), batch.len() - pos));
            }
            RenderOutcome::PageError => {
                if mark_failed(conn, item, Some(vendor))? == ApplyStatus::Applied {
                    state
                        .summary
                        .vendors
                        .entry(vendor.to_owned())
                        .or_default()
                        .failed += 1;
                }
            }
        }
    }
    Ok((rendered, None, 0))
}

#[allow(clippy::too_many_arguments)]
fn run_scans(
    conn: &LibraryDb,
    library_root: &Path,
    renderer: &dyn PageRenderer,
    runtime: &dyn Tier2Runtime,
    quota: &dyn QuotaProbe,
    config: &Tier2Config,
    prior_done: &BTreeMap<(String, u32), PriorDone>,
    scans: &[WorkItem],
    state: &mut PassState,
    tokenize: Option<crate::keyword::Tokenize>,
) -> Result<(), WeftonError> {
    let mut scan_idx = 0usize;
    while scan_idx < scans.len() {
        if state.pdfium_unavailable_msg.is_some() {
            state
                .summary
                .vendors
                .entry(config.primary_vendor.clone())
                .or_default()
                .pending += scans.len() - scan_idx;
            break;
        }
        let fallback = secondary_vendor(&config.primary_vendor);
        let vendor = match pick_vendor(
            &config.primary_vendor,
            fallback,
            quota,
            config.quota_floor_percent,
        ) {
            Ok(v) => v,
            Err(notice) => {
                state.record_pause(notice);
                state
                    .summary
                    .vendors
                    .entry(config.primary_vendor.clone())
                    .or_default()
                    .pending += scans.len() - scan_idx;
                break;
            }
        };
        let (k_max, long_side) = packet_layout(&vendor, Tier2Reason::Scan);
        let end = (scan_idx + k_max).min(scans.len());
        let batch = &scans[scan_idx..end];
        scan_idx = end;

        let (rendered, unavail, rem_in_batch) = render_batch(
            conn,
            library_root,
            renderer,
            batch,
            prior_done,
            &vendor,
            state,
            tokenize,
        )?;
        if let Some(msg) = unavail {
            state.pdfium_unavailable_msg = Some(msg);
            let pending = rem_in_batch + (scans.len() - scan_idx);
            state.summary.vendors.entry(vendor).or_default().pending += pending;
            break;
        }
        if rendered.is_empty() {
            continue;
        }
        let pngs: Vec<Vec<u8>> = rendered.iter().map(|t| t.png.clone()).collect();
        let mosaic_png = match mosaic::build_mosaic_png(&pngs, long_side) {
            Ok(m) => m,
            Err(_) => {
                for t in &rendered {
                    if mark_failed(conn, t.item, Some(&vendor))? == ApplyStatus::Applied {
                        state
                            .summary
                            .vendors
                            .entry(vendor.clone())
                            .or_default()
                            .failed += 1;
                    }
                }
                continue;
            }
        };
        let prompt = mosaic::build_mosaic_prompt(rendered.len(), false);
        let primary_reply = match runtime.read(&vendor, &mosaic_png, &prompt, config.deadline) {
            Ok(r) => {
                let st = state.summary.vendors.entry(vendor.clone()).or_default();
                st.sent += 1;
                st.tokens_in += r.tokens_in;
                st.tokens_out += r.tokens_out;
                r
            }
            Err(error) if stop_notice(&error).is_some() => {
                state.record_pause(stop_notice(&error).unwrap_or_default());
                state.summary.vendors.entry(vendor).or_default().pending +=
                    rendered.len() + (scans.len() - scan_idx);
                break;
            }
            Err(_) => {
                for t in &rendered {
                    if mark_failed(conn, t.item, Some(&vendor))? == ApplyStatus::Applied {
                        state
                            .summary
                            .vendors
                            .entry(vendor.clone())
                            .or_default()
                            .failed += 1;
                    }
                }
                continue;
            }
        };
        let parsed_primary = mosaic::parse_tile_reply(&primary_reply.text);
        let per_tile_in = primary_reply.tokens_in / rendered.len().max(1) as u64;
        let per_tile_out = primary_reply.tokens_out / rendered.len().max(1) as u64;
        let tile_count = rendered.len();

        for (pos, tile) in rendered.into_iter().enumerate() {
            let tile_no = pos + 1;
            let Some(mut text) = parsed_primary.get(&tile_no).cloned() else {
                if mark_failed(conn, tile.item, Some(&vendor))? == ApplyStatus::Applied {
                    state
                        .summary
                        .vendors
                        .entry(vendor.clone())
                        .or_default()
                        .failed += 1;
                }
                continue;
            };
            let mut commit_vendor = vendor.clone();
            let mut commit_in = per_tile_in;
            let mut commit_out = per_tile_out;
            if mosaic::is_unreadable_only(&text) || text.trim().is_empty() {
                if tile_count <= 1 {
                    if mark_failed(conn, tile.item, Some(&vendor))? == ApplyStatus::Applied {
                        state
                            .summary
                            .vendors
                            .entry(vendor.clone())
                            .or_default()
                            .failed += 1;
                    }
                    continue;
                }
                let retry_vendor = match pick_vendor(
                    &vendor,
                    secondary_vendor(&vendor),
                    quota,
                    config.quota_floor_percent,
                ) {
                    Ok(v) => v,
                    Err(notice) => {
                        state.record_pause(notice);
                        state
                            .summary
                            .vendors
                            .entry(vendor.clone())
                            .or_default()
                            .pending += 1;
                        continue;
                    }
                };
                let retry_prompt = mosaic::build_mosaic_prompt(1, false);
                match runtime.read(&retry_vendor, &tile.png, &retry_prompt, config.deadline) {
                    Ok(retry_reply) => {
                        let st = state
                            .summary
                            .vendors
                            .entry(retry_vendor.clone())
                            .or_default();
                        st.sent += 1;
                        st.tokens_in += retry_reply.tokens_in;
                        st.tokens_out += retry_reply.tokens_out;
                        let retry_tiles = mosaic::parse_tile_reply(&retry_reply.text);
                        match retry_tiles.get(&1) {
                            Some(t) if !mosaic::is_unreadable_only(t) && !t.trim().is_empty() => {
                                text = t.clone();
                                commit_vendor = retry_vendor;
                                commit_in = per_tile_in.saturating_add(retry_reply.tokens_in);
                                commit_out = per_tile_out.saturating_add(retry_reply.tokens_out);
                            }
                            _ => {
                                if mark_failed(conn, tile.item, Some(&retry_vendor))?
                                    == ApplyStatus::Applied
                                {
                                    state
                                        .summary
                                        .vendors
                                        .entry(retry_vendor)
                                        .or_default()
                                        .failed += 1;
                                }
                                continue;
                            }
                        }
                    }
                    Err(error) if stop_notice(&error).is_some() => {
                        state.record_pause(stop_notice(&error).unwrap_or_default());
                        state
                            .summary
                            .vendors
                            .entry(retry_vendor)
                            .or_default()
                            .pending += 1;
                        continue;
                    }
                    Err(_) => {
                        if mark_failed(conn, tile.item, Some(&retry_vendor))?
                            == ApplyStatus::Applied
                        {
                            state
                                .summary
                                .vendors
                                .entry(retry_vendor)
                                .or_default()
                                .failed += 1;
                        }
                        continue;
                    }
                }
            }
            let outcome = PageOutcome {
                vendor: &commit_vendor,
                reading: &text,
                verified: false,
                verify_vendor: None,
                verify_reading: None,
                tokens_in: commit_in,
                tokens_out: commit_out,
                render_hash: &tile.render_hash,
            };
            if replace_page_chunks_and_mark_done(conn, tile.item, &outcome, tokenize)?
                == ApplyStatus::Applied
            {
                state.chunks_mutated = true;
                state.summary.vendors.entry(commit_vendor).or_default().done += 1;
            }
        }
    }
    Ok(())
}

pub(super) fn run_tier2_pass_inner(
    conn: &LibraryDb,
    library_root: &Path,
    renderer: &dyn PageRenderer,
    runtime: &dyn Tier2Runtime,
    quota: &dyn QuotaProbe,
    config: &Tier2Config,
    sync_targets: &Tier2SyncTargets<'_>,
) -> Result<Tier2PassSummary, WeftonError> {
    let tokenize = sync_targets.keyword.and_then(|kw| kw.tokenize_fn());
    let reconcile = sync_pending_internal(conn, tokenize)?;
    let prior_done = snapshot_prior_done_renders(conn)?;
    let mut state = PassState {
        summary: Tier2PassSummary::default(),
        chunks_mutated: reconcile.chunks_mutated,
        paused_notice: None,
        pdfium_unavailable_msg: None,
    };

    let work = load_work_items(conn)?;
    if work.is_empty() {
        if state.chunks_mutated {
            sync_search_indexes(conn, sync_targets)?;
        }
        return Ok(state.summary);
    }

    let mut cached_tables: BTreeMap<String, Vec<WorkItem>> = BTreeMap::new();
    let mut fresh_tables: Vec<WorkItem> = Vec::new();
    let mut scans: Vec<WorkItem> = Vec::new();
    for item in work {
        if item.reason == Tier2Reason::HardTable {
            if let (Some(v), Some(_)) = (&item.cached_vendor, &item.cached_reading) {
                cached_tables.entry(v.clone()).or_default().push(item);
            } else {
                fresh_tables.push(item);
            }
        } else {
            scans.push(item);
        }
    }

    let waiting =
        cached_tables.values().map(Vec::len).sum::<usize>() + fresh_tables.len() + scans.len();
    if waiting > 0 {
        runtime.plan(waiting);
    }

    run_cached_tables(
        conn,
        library_root,
        renderer,
        runtime,
        quota,
        config,
        &prior_done,
        cached_tables,
        &mut state,
        tokenize,
    )?;
    run_fresh_tables(
        conn,
        library_root,
        renderer,
        runtime,
        quota,
        config,
        &prior_done,
        &fresh_tables,
        &mut state,
        tokenize,
    )?;
    run_scans(
        conn,
        library_root,
        renderer,
        runtime,
        quota,
        config,
        &prior_done,
        &scans,
        &mut state,
        tokenize,
    )?;

    if let Some(msg) = state.pdfium_unavailable_msg {
        push_unique_notice(
            &mut state.summary.notices,
            REASON_PDFIUM_UNAVAILABLE.to_owned(),
        );
        if state.summary.error.is_none() {
            state.summary.error = Some(msg);
        }
    }
    if let Some(notice) = state.paused_notice {
        push_unique_notice(&mut state.summary.notices, notice);
    }
    if state.chunks_mutated {
        sync_search_indexes(conn, sync_targets)?;
    }
    Ok(state.summary)
}
