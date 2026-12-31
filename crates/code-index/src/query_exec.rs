//! Streaming DB-phase execution, overlay shadow checking, and SQLite deadline guards.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use rusqlite::{Connection, params};
use wefton_foundation::core_error::WeftonError;

use crate::generations::{GenerationReader, OpenedGeneration, RepoIndexPaths};
use crate::query::{Deadline, FindRequest, FindSubcommand};
use crate::query_cursor::{QueryContinuation, QueryStage, Source, SourceResumeKey};
use crate::query_edges::query_edges;
use crate::query_live::{FindResultItem, verify_live_line_bounded};
use crate::query_pack::query_text_resumable;
use crate::query_structure::{
    is_sqlite_interrupted, query_files, query_outline, query_related, query_symbols,
    read_line_snippet_bounded,
};
use crate::schema::get_meta;
use crate::schema::sqlite_err;
use crate::text_layer::{ContentSource, TextIndexBackend};

pub(crate) fn estimate_item_bytes(item: &FindResultItem) -> usize {
    48 + item.path.len()
        + item.name.as_ref().map_or(0, String::len)
        + item.function.as_ref().map_or(0, |name| name.len() + 14)
        + item.snippet.as_ref().map_or(0, String::len)
        + item.caller.as_ref().map_or(0, |site| {
            site.defined_at.len() + site.text.as_ref().map_or(0, String::len)
        })
}

pub(crate) struct OverlayShadowChecker<'a> {
    conn: Option<&'a Connection>,
    cache: BTreeMap<String, bool>,
}

impl<'a> OverlayShadowChecker<'a> {
    pub(crate) fn new(conn: Option<&'a Connection>) -> Self {
        Self {
            conn,
            cache: BTreeMap::new(),
        }
    }

    pub(crate) fn is_shadowed(&mut self, path: &str, deadline: Deadline<'_>) -> Result<bool, ()> {
        if deadline.expired() {
            return Err(());
        }
        let Some(conn) = self.conn else {
            return Ok(false);
        };
        if let Some(&cached) = self.cache.get(path) {
            return Ok(cached);
        }
        match conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM files WHERE path = ?1)",
            params![path],
            |r| r.get::<_, i64>(0),
        ) {
            Ok(v) => {
                let shadowed = v != 0;
                self.cache.insert(path.to_owned(), shadowed);
                Ok(shadowed)
            }
            Err(e) if is_sqlite_interrupted(&e) => Err(()),
            Err(_) => Ok(false),
        }
    }
}

/// Paths an overlay replaces or deletes.
pub(crate) fn indexed_paths(conn: &Connection) -> Result<Vec<String>, WeftonError> {
    let mut stmt = conn
        .prepare("SELECT path FROM files")
        .map_err(|e| sqlite_err("find_overlay_paths_failed", e))?;
    let rows = stmt
        .query_map([], |r| r.get(0))
        .map_err(|e| sqlite_err("find_overlay_paths_failed", e))?;
    rows.collect::<Result<_, _>>()
        .map_err(|e| sqlite_err("find_overlay_paths_failed", e))
}

pub(crate) struct DbPhaseCtx<'a, 'b, 'c> {
    pub exclusion: Option<&'a crate::exclusions::ExclusionEngine>,
    pub guard_root: Option<&'a std::path::Path>,
    pub request: &'a FindRequest,
    pub conn: &'a Connection,
    pub source_label: &'a str,
    pub shadow: Option<&'a mut OverlayShadowChecker<'b>>,
    pub text_backend: &'a dyn TextIndexBackend,
    pub live_dirty_set: &'a BTreeSet<String>,
    pub stale_paths: &'a mut BTreeSet<String>,
    pub dropped_stale: &'a mut u64,
    pub deadline: Deadline<'a>,
    pub page_byte_target: usize,
    pub page_buf: &'a mut Vec<(FindResultItem, QueryContinuation)>,
    pub est_bytes: &'a mut usize,
    pub progress_cursor: &'a mut Option<QueryContinuation>,
    pub stopped_early: &'a mut bool,
    pub stopped_by_deadline: &'a mut bool,
    pub stage_hook: &'a mut dyn FnMut(QueryStage, &str),
    pub whose: &'c wefton_foundation::git_repo::GitRepo,
}

pub(crate) fn run_db_phase(
    ctx: &mut DbPhaseCtx<'_, '_, '_>,
    mut after: Option<SourceResumeKey>,
    source: Source,
) -> Result<(), WeftonError> {
    let _guard = SqliteDeadlineGuard::arm(ctx.conn, ctx.deadline);
    let batch_limit = (ctx.request.byte_budget / 48).clamp(32, 512);
    loop {
        if ctx.deadline.expired() {
            *ctx.stopped_by_deadline = true;
            *ctx.stopped_early = true;
            break;
        }
        (ctx.stage_hook)(QueryStage::Execution, ctx.source_label);
        if ctx.deadline.expired() {
            *ctx.stopped_by_deadline = true;
            *ctx.stopped_early = true;
            break;
        }
        let mut batch_truncated = false;
        let mut batch_hit_deadline = false;
        let mut batch_progress_key: Option<SourceResumeKey> = None;
        let items = query_single_db_resumable(
            ctx.request,
            ctx.conn,
            ctx.source_label,
            ctx.text_backend,
            ctx.stale_paths,
            after.as_ref(),
            ctx.deadline,
            batch_limit,
            ctx.whose,
            &mut batch_truncated,
            &mut batch_hit_deadline,
            &mut batch_progress_key,
        )?;

        let mut last_evaluated: Option<SourceResumeKey> = None;
        for (mut item, key) in items {
            if !ctx.request.keeps(&item) {
                *ctx.progress_cursor = Some(source.after(key.clone()));
                last_evaluated = Some(key);
                continue;
            }
            // The door is asked now, at the moment text would leave:
            // a file listed after it was indexed loses its hits here,
            // before any live line is read from it.
            if let (Some(engine), Some(root)) = (ctx.exclusion, ctx.guard_root)
                && engine.classify_protected(root, &item.path).is_some()
            {
                *ctx.progress_cursor = Some(source.after(key.clone()));
                last_evaluated = Some(key);
                continue;
            }
            (ctx.stage_hook)(QueryStage::Merge, &item.path);
            if ctx.deadline.expired() {
                *ctx.stopped_by_deadline = true;
                *ctx.stopped_early = true;
                break;
            }
            if let Some(sh) = ctx.shadow.as_deref_mut() {
                match sh.is_shadowed(&item.path, ctx.deadline) {
                    Ok(true) => {
                        *ctx.progress_cursor = Some(source.after(key.clone()));
                        last_evaluated = Some(key);
                        continue;
                    }
                    Ok(false) => {}
                    Err(()) => {
                        *ctx.stopped_by_deadline = true;
                        *ctx.stopped_early = true;
                        break;
                    }
                }
            }
            if ctx.live_dirty_set.contains(&item.path) {
                if let Some(wt) = ctx.request.worktree_root.as_deref() {
                    let needle = item
                        .name
                        .as_deref()
                        .map(|n| n.rsplit("::").next().unwrap_or(n));
                    match verify_live_line_bounded(
                        wt,
                        &item.path,
                        item.line,
                        needle,
                        Some(ctx.deadline),
                    ) {
                        Ok(false) => {
                            *ctx.dropped_stale += 1;
                            ctx.stale_paths.insert(item.path);
                        }
                        Ok(true) => {}
                        Err(()) => {
                            *ctx.stopped_by_deadline = true;
                            *ctx.stopped_early = true;
                            break;
                        }
                    }
                }
                *ctx.progress_cursor = Some(source.after(key.clone()));
                last_evaluated = Some(key);
                continue;
            }
            // Text hits already have the matching line from the bytes
            // verified against this generation. Do not reopen the pathname.
            if let Some(wt) = ctx.request.worktree_root.as_deref()
                && ctx.request.subcommand != FindSubcommand::Text
            {
                let needle = match ctx.request.subcommand {
                    FindSubcommand::Files | FindSubcommand::Outline | FindSubcommand::Related => {
                        None
                    }
                    _ => item
                        .name
                        .as_deref()
                        .map(|n| n.rsplit("::").next().unwrap_or(n)),
                };
                let needle = needle.map(str::to_owned);
                match read_line_snippet_bounded(wt, &mut item, needle.as_deref(), ctx.deadline) {
                    Ok(false) => {
                        *ctx.dropped_stale += 1;
                        ctx.stale_paths.insert(item.path);
                        *ctx.progress_cursor = Some(source.after(key.clone()));
                        last_evaluated = Some(key);
                        continue;
                    }
                    Ok(true) => {}
                    Err(()) => {
                        *ctx.stopped_by_deadline = true;
                        *ctx.stopped_early = true;
                        break;
                    }
                }
            }
            if let Some((prev, _)) = ctx.page_buf.last()
                && prev.path == item.path
                && prev.line == item.line
                && prev.source == item.source
                && prev.name == item.name
            {
                *ctx.progress_cursor = Some(source.after(key.clone()));
                last_evaluated = Some(key);
                continue;
            }
            *ctx.est_bytes += estimate_item_bytes(&item);
            let cont = source.after(key.clone());
            ctx.page_buf.push((item, cont.clone()));
            *ctx.progress_cursor = Some(cont);
            last_evaluated = Some(key);
            if *ctx.est_bytes > ctx.page_byte_target {
                *ctx.stopped_early = true;
                break;
            }
        }

        if *ctx.stopped_early || *ctx.stopped_by_deadline {
            break;
        }
        if batch_hit_deadline {
            if let Some(pk) = batch_progress_key.or(last_evaluated) {
                *ctx.progress_cursor = Some(source.after(pk));
            }
            *ctx.stopped_by_deadline = true;
            *ctx.stopped_early = true;
            break;
        }
        if batch_truncated {
            let next_after = batch_progress_key.or(last_evaluated);
            if next_after == after || next_after.is_none() {
                *ctx.stopped_early = true;
                break;
            }
            // A filtered batch may contain no output. Preserve the last
            // examined key even if the next SQL call hits the deadline.
            *ctx.progress_cursor = next_after.clone().map(|key| source.after(key));
            after = next_after;
            continue;
        }
        break;
    }
    Ok(())
}

fn is_hard_security_refusal(err: &WeftonError) -> bool {
    matches!(
        err.details.get("reason").and_then(|v| match v {
            wefton_foundation::core_error::JsonValue::String(s) => Some(s.as_str()),
            _ => None,
        }),
        Some("index_repo_id_mismatch" | "index_commit_mismatch" | "index_space_id_mismatch")
    )
}

pub(crate) fn open_generations(
    request: &FindRequest,
) -> Result<(String, Option<OpenedGeneration>, Option<OpenedGeneration>), WeftonError> {
    let base_ptr = request.index_dir.join("CURRENT");
    if !request.index_dir.exists() || !base_ptr.exists() {
        return Ok(("absent".into(), None, None));
    }
    let base = match GenerationReader::open_base_in_dir(&request.index_dir, &request.repo_id) {
        Ok(g) => g,
        Err(err) if is_hard_security_refusal(&err) => return Err(err),
        Err(_) => return Ok(("bad".into(), None, None)),
    };
    let degraded = get_meta(&base.conn, "degraded_reason")
        .ok()
        .flatten()
        .is_some_and(|s| !s.is_empty());
    let mut state = if degraded { "degraded" } else { "ready" }.to_owned();

    let overlay = if let Some(sid) = request.space_id.as_deref() {
        let ptr_name = RepoIndexPaths::overlay_pointer_filename(sid)?;
        if request.index_dir.join(ptr_name).exists() {
            match GenerationReader::open_overlay_in_dir(&request.index_dir, &request.repo_id, sid) {
                Ok(ov) => Some(ov),
                Err(err) if is_hard_security_refusal(&err) => return Err(err),
                Err(_) => {
                    state = "bad".to_owned();
                    None
                }
            }
        } else {
            None
        }
    } else {
        None
    };

    Ok((state, Some(base), overlay))
}

pub(crate) struct SqliteDeadlineGuard {
    cancel_tx: Option<std::sync::mpsc::Sender<()>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl SqliteDeadlineGuard {
    pub(crate) fn arm(conn: &Connection, deadline: Deadline<'_>) -> Option<Self> {
        // A manual clock only advances between SQLite calls. A real timer
        // would race the row checks and interrupt a frozen test clock.
        if deadline.clock.is_some() {
            return None;
        }
        let deadline = deadline.at;
        let interrupt = conn.get_interrupt_handle();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let handle = std::thread::spawn(move || {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero()
                || matches!(
                    rx.recv_timeout(rem),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                )
            {
                interrupt.interrupt();
            }
        });
        Some(Self {
            cancel_tx: Some(tx),
            handle: Some(handle),
        })
    }
}

impl Drop for SqliteDeadlineGuard {
    fn drop(&mut self) {
        drop(self.cancel_tx.take());
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn query_single_db_resumable(
    request: &FindRequest,
    conn: &Connection,
    source_label: &str,
    text_backend: &dyn TextIndexBackend,
    stale_paths: &mut BTreeSet<String>,
    after: Option<&SourceResumeKey>,
    deadline: Deadline<'_>,
    max_rows: usize,
    whose: &wefton_foundation::git_repo::GitRepo,
    truncated: &mut bool,
    hit_deadline: &mut bool,
    progress_key: &mut Option<SourceResumeKey>,
) -> Result<Vec<(FindResultItem, SourceResumeKey)>, WeftonError> {
    match request.subcommand {
        FindSubcommand::Symbol => query_symbols(
            conn,
            &request.query,
            source_label,
            after,
            deadline,
            max_rows,
            truncated,
            hit_deadline,
        ),
        FindSubcommand::Refs
        | FindSubcommand::Callers
        | FindSubcommand::Callees
        | FindSubcommand::Impact => query_edges(
            request.subcommand,
            conn,
            &request.query,
            (request.path_prefix.as_deref(), request.kind.as_deref()),
            source_label,
            after,
            deadline,
            max_rows,
            truncated,
            hit_deadline,
        ),
        FindSubcommand::Outline => query_outline(
            conn,
            &request.query,
            source_label,
            after,
            deadline,
            max_rows,
            truncated,
            hit_deadline,
        ),
        FindSubcommand::Files => query_files(
            conn,
            &request.query,
            request.is_regex,
            source_label,
            after,
            deadline,
            max_rows,
            truncated,
            hit_deadline,
            progress_key,
        ),
        FindSubcommand::Text => {
            let content_src = if let Some(wt) = request.worktree_root.as_deref() {
                Some(ContentSource::VerifiedWorktree { worktree_root: wt })
            } else {
                request
                    .repo_root
                    .as_deref()
                    .map(|repo| ContentSource::GitObjects { repo_root: repo })
            };
            let batch = query_text_resumable(
                conn,
                &request.query,
                request.is_regex,
                source_label,
                text_backend,
                content_src.as_ref(),
                after,
                deadline,
                max_rows,
                whose,
            )?;
            for s in batch.stale_paths {
                stale_paths.insert(s);
            }
            *truncated = batch.truncated;
            *hit_deadline = batch.hit_deadline;
            if !request.include_symbols {
                *progress_key = batch.progress_key;
                return Ok(batch.items);
            }

            // Both streams are ordered by (path, line). Only publish the prefix
            // examined by both. The next key skips the entire last line, even
            // if several definitions on it straddled a batch boundary.
            let mut symbols_more = false;
            let mut after_line = after.cloned();
            if let Some(key) = &mut after_line {
                key.skip = i64::MAX as usize;
            }
            let mut symbols = query_symbols(
                conn,
                &request.query,
                source_label,
                after_line.as_ref(),
                deadline,
                max_rows,
                &mut symbols_more,
                hit_deadline,
            )?;
            *truncated |= symbols_more;
            let end = |rows: &[(FindResultItem, SourceResumeKey)]| {
                rows.last().map(|(hit, _)| (hit.path.clone(), hit.line))
            };
            let symbols_end = symbols_more.then(|| end(&symbols));
            let text_end = batch.truncated.then(|| end(&batch.items));
            symbols.extend(batch.items);
            for limit in [symbols_end, text_end].into_iter().flatten() {
                symbols.retain(|(item, _)| {
                    limit
                        .as_ref()
                        .is_some_and(|(path, line)| (&item.path, item.line) <= (path, *line))
                });
            }
            symbols.sort_by(|(a, _), (b, _)| (&a.path, a.line).cmp(&(&b.path, b.line)));
            symbols.dedup_by(|(a, _), (b, _)| a.path == b.path && a.line == b.line);
            Ok(symbols)
        }
        FindSubcommand::Related => query_related(
            &request.query,
            conn,
            source_label,
            text_backend,
            after,
            deadline,
            max_rows,
            truncated,
            hit_deadline,
        ),
    }
}
