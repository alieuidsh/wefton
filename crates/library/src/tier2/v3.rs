use super::mutate::{
    ApplyStatus, PageOutcome, cache_primary_pending, mark_disagree, mark_failed,
    mark_failed_with_cached_primary, replace_page_chunks_and_mark_done,
};
use super::runner::{
    PassState, packet_layout, pick_vendor, render_batch, secondary_vendor, vendor_quota_ok,
};
use super::store::{PriorDone, WorkItem};
use super::{QuotaProbe, Tier2Config, Tier2Runtime, mosaic, stop_notice, verify};
use crate::ingest::pdf_detect::{PageRenderer, Tier2Reason};
use std::collections::BTreeMap;
use std::path::Path;
use wefton_foundation::core_error::WeftonError;
use wefton_storage::st_store::LibraryDb;

pub(super) struct VerifierTile<'a> {
    pub item: &'a WorkItem,
    pub png: Vec<u8>,
    pub render_hash: String,
    pub primary_vendor: String,
    pub primary_text: String,
    pub primary_tokens_in: u64,
    pub primary_tokens_out: u64,
    pub already_cached: bool,
}

fn mark_verifier_tile_failed(
    conn: &LibraryDb,
    v2: &str,
    t: &VerifierTile<'_>,
) -> Result<ApplyStatus, WeftonError> {
    if t.already_cached {
        mark_failed(conn, t.item, Some(v2))
    } else {
        mark_failed_with_cached_primary(
            conn,
            t.item,
            &t.primary_vendor,
            &t.primary_text,
            &t.render_hash,
            t.primary_tokens_in,
            t.primary_tokens_out,
        )
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_v3_verifier_chunks(
    conn: &LibraryDb,
    runtime: &dyn Tier2Runtime,
    quota: &dyn QuotaProbe,
    config: &Tier2Config,
    v2: &str,
    tiles: &[VerifierTile<'_>],
    state: &mut PassState,
    tokenize: Option<crate::keyword::Tokenize>,
) -> Result<(), WeftonError> {
    let (v2_k_max, v2_long_side) = packet_layout(v2, Tier2Reason::HardTable);
    let mut offset = 0usize;
    while offset < tiles.len() {
        let end = (offset + v2_k_max).min(tiles.len());
        let chunk = &tiles[offset..end];
        if let Err(notice) = vendor_quota_ok(v2, quota, config.quota_floor_percent) {
            state.record_pause(notice);
            for t in &tiles[offset..] {
                if !t.already_cached {
                    let _ = cache_primary_pending(
                        conn,
                        t.item,
                        &t.primary_vendor,
                        &t.primary_text,
                        &t.render_hash,
                        t.primary_tokens_in,
                        t.primary_tokens_out,
                    )?;
                }
                state
                    .summary
                    .vendors
                    .entry(t.primary_vendor.clone())
                    .or_default()
                    .pending += 1;
            }
            return Ok(());
        }
        let pngs: Vec<Vec<u8>> = chunk.iter().map(|t| t.png.clone()).collect();
        let v2_mosaic = match mosaic::build_mosaic_png(&pngs, v2_long_side) {
            Ok(m) => m,
            Err(_) => {
                for t in chunk {
                    if mark_verifier_tile_failed(conn, v2, t)? == ApplyStatus::Applied {
                        state
                            .summary
                            .vendors
                            .entry(v2.to_owned())
                            .or_default()
                            .failed += 1;
                    }
                }
                offset = end;
                continue;
            }
        };
        let v2_prompt = mosaic::build_mosaic_prompt(chunk.len(), true);
        let vr = match runtime.read(v2, &v2_mosaic, &v2_prompt, config.deadline) {
            Ok(r) => {
                let st = state.summary.vendors.entry(v2.to_owned()).or_default();
                st.sent += 1;
                st.tokens_in += r.tokens_in;
                st.tokens_out += r.tokens_out;
                r
            }
            Err(error) if stop_notice(&error).is_some() => {
                state.record_pause(stop_notice(&error).unwrap_or_default());
                for t in &tiles[offset..] {
                    if !t.already_cached {
                        let _ = cache_primary_pending(
                            conn,
                            t.item,
                            &t.primary_vendor,
                            &t.primary_text,
                            &t.render_hash,
                            t.primary_tokens_in,
                            t.primary_tokens_out,
                        )?;
                    }
                    state
                        .summary
                        .vendors
                        .entry(t.primary_vendor.clone())
                        .or_default()
                        .pending += 1;
                }
                return Ok(());
            }
            Err(_) => {
                for t in chunk {
                    if mark_verifier_tile_failed(conn, v2, t)? == ApplyStatus::Applied {
                        state
                            .summary
                            .vendors
                            .entry(v2.to_owned())
                            .or_default()
                            .failed += 1;
                    }
                }
                offset = end;
                continue;
            }
        };
        let v2_map = mosaic::parse_tile_reply(&vr.text);
        for (pos, t) in chunk.iter().enumerate() {
            let tile_no = pos + 1;
            let (tok_in, tok_out) = if t.already_cached {
                (0, 0)
            } else {
                (t.primary_tokens_in, t.primary_tokens_out)
            };
            if let Some(v2_text) = v2_map.get(&tile_no) {
                let outcome = PageOutcome {
                    vendor: &t.primary_vendor,
                    reading: &t.primary_text,
                    verified: true,
                    verify_vendor: Some(v2),
                    verify_reading: Some(v2_text),
                    tokens_in: tok_in,
                    tokens_out: tok_out,
                    render_hash: &t.render_hash,
                };
                if verify::tables_agree(&t.primary_text, v2_text) {
                    if replace_page_chunks_and_mark_done(conn, t.item, &outcome, tokenize)?
                        == ApplyStatus::Applied
                    {
                        state.chunks_mutated = true;
                        state
                            .summary
                            .vendors
                            .entry(t.primary_vendor.clone())
                            .or_default()
                            .done += 1;
                    }
                } else if mark_disagree(conn, t.item, &outcome)? == ApplyStatus::Applied {
                    state
                        .summary
                        .vendors
                        .entry(t.primary_vendor.clone())
                        .or_default()
                        .disagree += 1;
                }
            } else {
                let outcome = PageOutcome {
                    vendor: &t.primary_vendor,
                    reading: &t.primary_text,
                    verified: false,
                    verify_vendor: Some(v2),
                    verify_reading: Some(""),
                    tokens_in: tok_in,
                    tokens_out: tok_out,
                    render_hash: &t.render_hash,
                };
                if mark_disagree(conn, t.item, &outcome)? == ApplyStatus::Applied {
                    state
                        .summary
                        .vendors
                        .entry(t.primary_vendor.clone())
                        .or_default()
                        .disagree += 1;
                }
            }
        }
        offset = end;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_cached_tables(
    conn: &LibraryDb,
    library_root: &Path,
    renderer: &dyn PageRenderer,
    runtime: &dyn Tier2Runtime,
    quota: &dyn QuotaProbe,
    config: &Tier2Config,
    prior_done: &BTreeMap<(String, u32), PriorDone>,
    cached_tables: BTreeMap<String, Vec<WorkItem>>,
    state: &mut PassState,
    tokenize: Option<crate::keyword::Tokenize>,
) -> Result<(), WeftonError> {
    for (primary_vendor, items) in cached_tables {
        if state.pdfium_unavailable_msg.is_some() {
            state
                .summary
                .vendors
                .entry(primary_vendor)
                .or_default()
                .pending += items.len();
            continue;
        }
        let v2 = secondary_vendor(&primary_vendor);
        if let Err(notice) = vendor_quota_ok(v2, quota, config.quota_floor_percent) {
            state.record_pause(notice);
            state
                .summary
                .vendors
                .entry(primary_vendor)
                .or_default()
                .pending += items.len();
            continue;
        }
        let (rendered, unavail, rem_in_batch) = render_batch(
            conn,
            library_root,
            renderer,
            &items,
            prior_done,
            v2,
            state,
            tokenize,
        )?;
        if let Some(msg) = unavail {
            state.pdfium_unavailable_msg = Some(msg);
            state
                .summary
                .vendors
                .entry(primary_vendor)
                .or_default()
                .pending += rem_in_batch;
            continue;
        }
        let v_tiles: Vec<VerifierTile<'_>> = rendered
            .into_iter()
            .filter_map(|rt| {
                let primary_text = rt.item.cached_reading.clone()?;
                Some(VerifierTile {
                    item: rt.item,
                    png: rt.png,
                    render_hash: rt.render_hash,
                    primary_vendor: primary_vendor.clone(),
                    primary_text,
                    primary_tokens_in: 0,
                    primary_tokens_out: 0,
                    already_cached: true,
                })
            })
            .collect();
        if !v_tiles.is_empty() {
            run_v3_verifier_chunks(conn, runtime, quota, config, v2, &v_tiles, state, tokenize)?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_fresh_tables(
    conn: &LibraryDb,
    library_root: &Path,
    renderer: &dyn PageRenderer,
    runtime: &dyn Tier2Runtime,
    quota: &dyn QuotaProbe,
    config: &Tier2Config,
    prior_done: &BTreeMap<(String, u32), PriorDone>,
    fresh_tables: &[WorkItem],
    state: &mut PassState,
    tokenize: Option<crate::keyword::Tokenize>,
) -> Result<(), WeftonError> {
    let mut idx = 0usize;
    while idx < fresh_tables.len() {
        if state.pdfium_unavailable_msg.is_some() {
            state
                .summary
                .vendors
                .entry(config.primary_vendor.clone())
                .or_default()
                .pending += fresh_tables.len() - idx;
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
                    .pending += fresh_tables.len() - idx;
                break;
            }
        };
        let v2 = secondary_vendor(&vendor);
        if let Err(notice) = vendor_quota_ok(v2, quota, config.quota_floor_percent) {
            state.record_pause(notice);
            state.summary.vendors.entry(vendor).or_default().pending += fresh_tables.len() - idx;
            break;
        }
        let (k_max, long_side) = packet_layout(&vendor, Tier2Reason::HardTable);
        let end = (idx + k_max).min(fresh_tables.len());
        let batch = &fresh_tables[idx..end];
        idx = end;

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
            let pending = rem_in_batch + (fresh_tables.len() - idx);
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
        let prompt = mosaic::build_mosaic_prompt(rendered.len(), true);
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
                    rendered.len() + (fresh_tables.len() - idx);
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

        let mut v_tiles: Vec<VerifierTile<'_>> = Vec::new();
        for (pos, tile) in rendered.into_iter().enumerate() {
            let tile_no = pos + 1;
            let Some(text) = parsed_primary.get(&tile_no).cloned() else {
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
            v_tiles.push(VerifierTile {
                item: tile.item,
                png: tile.png,
                render_hash: tile.render_hash,
                primary_vendor: vendor.clone(),
                primary_text: text,
                primary_tokens_in: per_tile_in,
                primary_tokens_out: per_tile_out,
                already_cached: false,
            });
        }
        if !v_tiles.is_empty() {
            run_v3_verifier_chunks(conn, runtime, quota, config, v2, &v_tiles, state, tokenize)?;
        }
    }
    Ok(())
}
