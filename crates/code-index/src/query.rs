//! Read-only in-space query engine for all `wefton find` subcommands.
//!
//! Creates ONE deadline at query start and propagates it through discovery, execution,
//! merging, snippet loading, and resumable multi-stage continuation cursors.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::Value;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

use crate::bilingual_error;
use crate::bounds::IndexBounds;
use crate::exclusions::{ExclusionConfig, ExclusionEngine};
use crate::generations::RepoIndexPaths;
use crate::git_objects::{is_git_deadline_err, resolve_commit_with_deadline};
use crate::graph_view::View;
use crate::query_complete::{Assessment, Cut, Gap, assess};
use crate::query_cursor::{QueryContinuation, QueryStage, Source, SourceResumeKey, digest};
use crate::query_edges::VIEW_SOURCE;
use crate::query_exec::{
    DbPhaseCtx, OverlayShadowChecker, SqliteDeadlineGuard, estimate_item_bytes, indexed_paths,
    open_generations, run_db_phase,
};
use crate::query_live::{
    DEFAULT_BYTE_BUDGET, EnvelopeMeta, FindResultItem, LiveFileScan, MAX_LIVE_SCAN_FILES,
    MAX_LIVE_SCAN_MS, collect_git_live_candidates_bounded, scan_single_live_file,
    validate_byte_budget,
};
use crate::query_pack::{
    pack_page_envelope, push_unscanned_bounded, sort_and_dedup_live_file_items,
};
use crate::query_partial::{about, read_after_limit};
use crate::query_structure::file_is_i2;
use crate::query_view::{ViewInputs, view_of_tree};
use crate::query_walk::WorktreeWalk;
use crate::schema::get_meta;
use crate::structure::StructureExtractor;
use crate::text_layer::{Fts5TrigramBackend, TextIndexBackend};
use crate::ts_extractor::TreeSitterExtractor;
use wefton_foundation::git_repo::GitRepo;

const MAX_UNSCANNED_REPORTED: usize = 200;

/// All 9 `wefton find` subcommands (Spec §5-6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindSubcommand {
    Symbol,
    Refs,
    Callers,
    Callees,
    Impact,
    Text,
    Files,
    Related,
    Outline,
}

impl FindSubcommand {
    pub const ALL: &'static [Self] = &[
        Self::Symbol,
        Self::Refs,
        Self::Callers,
        Self::Callees,
        Self::Impact,
        Self::Text,
        Self::Files,
        Self::Related,
        Self::Outline,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Symbol => "symbol",
            Self::Refs => "refs",
            Self::Callers => "callers",
            Self::Callees => "callees",
            Self::Impact => "impact",
            Self::Text => "text",
            Self::Files => "files",
            Self::Related => "related",
            Self::Outline => "outline",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "symbol" => Some(Self::Symbol),
            "refs" => Some(Self::Refs),
            "callers" => Some(Self::Callers),
            "callees" => Some(Self::Callees),
            "impact" => Some(Self::Impact),
            "text" => Some(Self::Text),
            "files" => Some(Self::Files),
            "related" => Some(Self::Related),
            "outline" => Some(Self::Outline),
            _ => None,
        }
    }
}

/// Request executed by `execute_find`.
#[derive(Debug, Clone)]
pub struct FindRequest {
    pub subcommand: FindSubcommand,
    pub query: String,
    pub is_regex: bool,
    /// Worker search combines definitions and literal matches at one position per line.
    pub include_symbols: bool,
    pub repo_id: String,
    pub index_dir: PathBuf,
    pub space_id: Option<String>,
    pub data_dir: Option<PathBuf>,
    pub worktree_root: Option<PathBuf>,
    pub repo_root: Option<PathBuf>,
    pub byte_budget: usize,
    pub cursor: Option<String>,
    /// Only matches in this file or folder (repository-relative).
    pub path_prefix: Option<String>,
    /// Only matches of this kind.
    pub kind: Option<String>,
    pub max_live_files: usize,
    pub max_live_ms: u64,
    pub max_query_ms: Option<u64>,
    pub max_query_live_ms: Option<u64>,
}

impl FindRequest {
    pub fn new(
        subcommand: FindSubcommand,
        query: impl Into<String>,
        repo_id: impl Into<String>,
        index_dir: PathBuf,
    ) -> Self {
        Self {
            subcommand,
            query: query.into(),
            is_regex: false,
            include_symbols: false,
            repo_id: repo_id.into(),
            index_dir,
            space_id: None,
            data_dir: None,
            worktree_root: None,
            repo_root: None,
            byte_budget: DEFAULT_BYTE_BUDGET,
            cursor: None,
            path_prefix: None,
            kind: None,
            max_live_files: MAX_LIVE_SCAN_FILES,
            max_live_ms: MAX_LIVE_SCAN_MS,
            max_query_ms: None,
            max_query_live_ms: None,
        }
    }

    /// Whether `--path` and `--kind` let this match through.
    pub(crate) fn keeps(&self, item: &FindResultItem) -> bool {
        self.keeps_path(&item.path)
            && self
                .kind
                .as_deref()
                .is_none_or(|kind| item.kind.as_deref() == Some(kind))
    }

    fn keeps_path(&self, path: &str) -> bool {
        self.path_prefix.as_deref().is_none_or(|prefix| {
            path.strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    }

    pub fn for_paths(
        subcommand: FindSubcommand,
        query: impl Into<String>,
        paths: &RepoIndexPaths,
    ) -> Self {
        Self::new(subcommand, query, &paths.repo_id, paths.repo_dir.clone())
    }
}

/// Output returned by `execute_find`.
#[derive(Debug, Clone)]
pub struct FindResponse {
    pub envelope: Value,
    pub encoded_json: String,
    pub total_matched: usize,
}

/// Execute a `wefton find <subcommand>` query using the default FTS5 backend and `TreeSitterExtractor`.
pub fn execute_find(request: &FindRequest, whose: &GitRepo) -> Result<FindResponse, WeftonError> {
    let backend = Fts5TrigramBackend::default();
    execute_find_with(request, &backend, TreeSitterExtractor::global(), whose)
}

/// Execute a `wefton find <subcommand>` query with an explicit text backend and structure extractor.
pub fn execute_find_with(
    request: &FindRequest,
    text_backend: &dyn TextIndexBackend,
    extractor: &dyn StructureExtractor,
    whose: &GitRepo,
) -> Result<FindResponse, WeftonError> {
    let mut noop = |_: QueryStage, _: &str| {};
    execute_find_with_stage_hook(request, text_backend, extractor, &mut noop, whose)
}

/// Execute a `wefton find` query with a stage observer hook (for deterministic stage-deadline testing).
pub fn execute_find_with_stage_hook(
    request: &FindRequest,
    text_backend: &dyn TextIndexBackend,
    extractor: &dyn StructureExtractor,
    stage_hook: &mut dyn FnMut(QueryStage, &str),
    whose: &GitRepo,
) -> Result<FindResponse, WeftonError> {
    execute_checked(request, text_backend, extractor, stage_hook, None, whose)
}

/// Drive the query clock from stage hooks in integration tests. The clock
/// belongs to this call only. Git and parser subprocesses retain real timeouts.
#[doc(hidden)]
pub fn execute_find_with_manual_clock(
    request: &FindRequest,
    clock: &Cell<Instant>,
    stage_hook: &mut dyn FnMut(QueryStage, &str),
    whose: &GitRepo,
) -> Result<FindResponse, WeftonError> {
    execute_find_with_manual_clock_and_backend(
        request,
        &Fts5TrigramBackend::default(),
        TreeSitterExtractor::global(),
        clock,
        stage_hook,
        whose,
    )
}

/// As above, with explicit backends for parser and worktree fixtures.
#[doc(hidden)]
pub fn execute_find_with_manual_clock_and_backend(
    request: &FindRequest,
    text_backend: &dyn TextIndexBackend,
    extractor: &dyn StructureExtractor,
    clock: &Cell<Instant>,
    stage_hook: &mut dyn FnMut(QueryStage, &str),
    whose: &GitRepo,
) -> Result<FindResponse, WeftonError> {
    execute_checked(
        request,
        text_backend,
        extractor,
        stage_hook,
        Some(clock),
        whose,
    )
}

fn execute_checked(
    request: &FindRequest,
    text_backend: &dyn TextIndexBackend,
    extractor: &dyn StructureExtractor,
    stage_hook: &mut dyn FnMut(QueryStage, &str),
    clock: Option<&Cell<Instant>>,
    whose: &GitRepo,
) -> Result<FindResponse, WeftonError> {
    let response = execute_page(request, text_backend, extractor, stage_hook, clock, whose)?;
    if let Some(next) = response.envelope["next_cursor"].as_str()
        && Some(next) == request.cursor.as_deref()
    {
        // A repeated timeout before the first indivisible operation completed
        // cannot be handled by advancing past unexamined data.
        return Err(no_progress());
    }
    Ok(response)
}

fn no_progress() -> WeftonError {
    bilingual_error(
        ErrorCode::InvalidInput,
        "find_no_progress",
        "no progress within the query deadline: narrow the query, or run it again when the host is less busy",
        "查詢時限內無法繼續：請縮小查詢範圍，或在主機較不忙時再查",
    )
}

#[derive(Clone, Copy)]
pub(crate) struct Deadline<'a> {
    pub at: Instant,
    pub clock: Option<&'a Cell<Instant>>,
}

impl From<Instant> for Deadline<'_> {
    fn from(at: Instant) -> Self {
        Self { at, clock: None }
    }
}

impl Deadline<'_> {
    pub fn now(self) -> Instant {
        self.clock.map_or_else(Instant::now, Cell::get)
    }

    // Git uses the system clock. Never interpret a simulated instant as a
    // real deadline. Keep the ordinary Git watchdog for manual-clock calls.
    pub fn git_deadline(self) -> Instant {
        match self.clock {
            None => self.at,
            Some(_) if self.expired() => Instant::now(),
            Some(_) => Instant::now() + crate::git_objects::DEFAULT_GIT_TIMEOUT,
        }
    }

    pub fn expired(self) -> bool {
        self.now() >= self.at
    }
}

fn execute_page(
    request: &FindRequest,
    text_backend: &dyn TextIndexBackend,
    extractor: &dyn StructureExtractor,
    stage_hook: &mut dyn FnMut(QueryStage, &str),
    clock: Option<&Cell<Instant>>,
    whose: &GitRepo,
) -> Result<FindResponse, WeftonError> {
    // Create ONE deadline at query start and propagate it through every stage.
    let query_started = clock.map_or_else(Instant::now, Cell::get);
    let bounds = IndexBounds::default();
    let budget = validate_byte_budget(request.byte_budget)?;
    let budget_ms = match (
        request.worktree_root.is_some(),
        request.max_query_ms,
        request.max_query_live_ms,
    ) {
        (true, _, Some(live_ms)) => live_ms,
        (true, Some(ms), None) => ms,
        (true, None, None) => bounds.max_query_live_ms,
        (false, Some(ms), _) => ms,
        (false, None, _) => bounds.max_query_ms,
    };
    let mut query_deadline = Deadline {
        at: query_started + Duration::from_millis(budget_ms),
        clock,
    };

    // 1. Open generations & validate cursor before any work.
    let (index_state, base_open, overlay_open) = open_generations(request)?;
    // Compiled at every query, so a list change holds at once and an
    // unreadable list fails the query closed.
    let compiled_excl = if request.worktree_root.is_some()
        || request.repo_root.is_some()
        || request.data_dir.is_some()
    {
        Some(ExclusionEngine::compile(&ExclusionConfig {
            data_dir: request.data_dir.clone(),
            ..Default::default()
        })?)
    } else {
        None
    };
    // Without a known root the guard still judges bare names, which
    // the relative probe matches at any root.
    let guard_root_owned;
    let guard_root = match request
        .worktree_root
        .as_deref()
        .or(request.repo_root.as_deref())
    {
        Some(root) => Some(root),
        None if compiled_excl.is_some() => {
            guard_root_owned = PathBuf::from("/");
            Some(guard_root_owned.as_path())
        }
        None => None,
    };
    // Length-delimited snapshot, including filenames for same-commit republication.
    let snapshot = serde_json::json!([
        request.subcommand.as_str(),
        request.query,
        request.is_regex,
        request.include_symbols,
        request.path_prefix,
        request.kind,
        request.repo_id,
        request.space_id,
        base_open.as_ref().map(|g| g.pointer.to_json()),
        overlay_open.as_ref().map(|g| g.pointer.to_json()),
        compiled_excl
            .as_ref()
            .map(ExclusionEngine::policy_fingerprint),
    ])
    .to_string();
    let fp = digest(&[
        snapshot.as_bytes(),
        request.index_dir.as_os_str().as_encoded_bytes(),
        request
            .worktree_root
            .as_deref()
            .map_or(&[][..], |p| p.as_os_str().as_encoded_bytes()),
        request
            .repo_root
            .as_deref()
            .map_or(&[][..], |p| p.as_os_str().as_encoded_bytes()),
    ]);
    // Fingerprint the original verb and filters. Execute the literal query
    // on these same open generations, sharing the clock and cursor.
    let literal = matches!(
        request.subcommand,
        FindSubcommand::Symbol
            | FindSubcommand::Refs
            | FindSubcommand::Callers
            | FindSubcommand::Callees
            | FindSubcommand::Impact
    ) && (request.worktree_root.is_some() || request.repo_root.is_some())
        && base_open
            .iter()
            .chain(&overlay_open)
            .any(|g| crate::query_complete::dropped_graph(&g.conn));
    let fallback;
    let request = if literal {
        fallback = FindRequest {
            subcommand: FindSubcommand::Text,
            kind: None,
            is_regex: false,
            ..request.clone()
        };
        &fallback
    } else {
        request
    };
    // Only an initial discovery timeout lacks a live snapshot. It has
    // consumed no data and can be retried with the original request.
    let discovery = Source::Discovery.start();
    let retry_discovery = request
        .cursor
        .as_ref()
        .is_some_and(|c| *c == discovery.encode(&fp));
    let index_commit = base_open.as_ref().map(|g| g.pointer.commit.clone());
    let base_behind = match (&base_open, &overlay_open) {
        (Some(b), Some(ov)) => ov.pointer.base_commit.as_deref() != Some(b.pointer.commit.as_str()),
        _ => false,
    };
    let mut structure = base_open
        .as_ref()
        .and_then(|g| get_meta(&g.conn, "structure_status").ok().flatten())
        .unwrap_or_else(|| "unsupported_language".to_owned());
    if request.subcommand == FindSubcommand::Outline && !request.query.is_empty() {
        let supported = match (&base_open, &overlay_open) {
            (_, Some(ov)) if file_is_i2(&ov.conn, &request.query) => true,
            (Some(b), _) if file_is_i2(&b.conn, &request.query) => true,
            (None, None) => TreeSitterExtractor::detect_language(&request.query).is_some(),
            _ => false,
        };
        if !supported {
            structure = "unsupported_language".to_owned();
        }
    }

    let mut stale_paths: BTreeSet<String> = BTreeSet::new();
    let mut unscanned_paths: Vec<String> = Vec::new();
    let mut unscanned_seen: BTreeSet<String> = BTreeSet::new();
    let mut dropped_stale = 0u64;

    // 2. Stage 1 — Discovery (git HEAD, diff, dirty paths) bounded by `query_deadline`.
    stage_hook(QueryStage::Discovery, "head");
    let mut wt_head: Option<String> = None;
    let mut discovery_timed_out = query_deadline.expired();
    let mut changes_unchecked = false;
    let branch_commit = if discovery_timed_out {
        overlay_open
            .as_ref()
            .map(|ov| ov.pointer.commit.clone())
            .or_else(|| index_commit.clone())
    } else if let Some(root) = request
        .worktree_root
        .as_deref()
        .or(request.repo_root.as_deref())
        .filter(|root| root.join(".git").exists() || root.join("HEAD").is_file())
    {
        match resolve_commit_with_deadline(root, "HEAD", query_deadline.git_deadline(), whose) {
            Ok(oid) => {
                if request.worktree_root.is_some() {
                    wt_head = Some(oid.clone());
                }
                Some(oid)
            }
            Err(err) if is_git_deadline_err(&err) => {
                discovery_timed_out = true;
                overlay_open
                    .as_ref()
                    .map(|ov| ov.pointer.commit.clone())
                    .or_else(|| index_commit.clone())
            }
            Err(_) => {
                // Without an index every file is read live, so nothing can be stale.
                changes_unchecked = request.worktree_root.is_some() && base_open.is_some();
                overlay_open
                    .as_ref()
                    .map(|ov| ov.pointer.commit.clone())
                    .or_else(|| index_commit.clone())
            }
        }
    } else {
        overlay_open
            .as_ref()
            .map(|ov| ov.pointer.commit.clone())
            .or_else(|| index_commit.clone())
    };

    let index_absent = base_open.is_none();
    let effective_indexed_commit = overlay_open
        .as_ref()
        .map(|ov| ov.pointer.commit.as_str())
        .or_else(|| base_open.as_ref().map(|b| b.pointer.commit.as_str()));
    let mut live_dirty_set: BTreeSet<String> = BTreeSet::new();
    let mut live_candidates: Vec<String> = Vec::new();
    let mut dirty_snapshot = String::new();
    if !discovery_timed_out
        && let (Some(wt), Some(excl)) = (request.worktree_root.as_deref(), compiled_excl.as_ref())
        && !index_absent
        && wt.join(".git").exists()
    {
        stage_hook(QueryStage::Discovery, "git_dirty");
        let disc = collect_git_live_candidates_bounded(
            wt,
            effective_indexed_commit,
            wt_head.as_deref(),
            excl,
            Some(&request.index_dir),
            query_deadline,
            whose,
        );
        discovery_timed_out = disc.timed_out;
        changes_unchecked |= disc.failed;
        dirty_snapshot = disc.snapshot;
        if !discovery_timed_out {
            for p in disc.candidates.iter().chain(&disc.deleted) {
                if query_deadline.expired() {
                    discovery_timed_out = true;
                    break;
                }
                live_dirty_set.insert(p.clone());
                stale_paths.insert(p.clone());
            }
            live_candidates = disc.candidates;
        }
    }
    if discovery_timed_out {
        if request.cursor.is_some() {
            return Err(no_progress());
        }
        push_unscanned_bounded(
            &mut unscanned_paths,
            &mut unscanned_seen,
            ".".into(),
            MAX_UNSCANNED_REPORTED,
        );
        let meta = EnvelopeMeta {
            index_state,
            index_commit,
            branch_commit,
            base_behind,
            stale_paths: Vec::new(),
            unscanned_paths,
            dropped_stale: 0,
            live_partial: true,
            structure,
            gaps: if literal {
                vec![Gap::LiteralSearch]
            } else {
                Vec::new()
            },
            omitted: crate::query_complete::omitted(
                request.subcommand,
                base_open.as_ref(),
                overlay_open.as_ref(),
            ),
            unresolved: None,
            cut: Some(Cut::new(request.subcommand, None)),
        };
        // Git did not answer in time: give what the index holds, and say so.
        let mut meta = meta;
        let mut found = Vec::new();
        if let Some(base) = &base_open
            && request.cursor.is_none()
        {
            let limits = (budget.saturating_add(1024), clock.is_none());
            let unchanged = BTreeSet::new();
            found = read_after_limit(request, &base.conn, &unchanged, text_backend, limits, whose)?
                .into_iter()
                .map(|item| (item, discovery.clone()))
                .collect();
            let about = about(&base.conn, request);
            meta.cut = Some(Cut::new(request.subcommand, about));
        }
        let (envelope, encoded_json) = pack_page_envelope(
            &found,
            Some(&discovery),
            false,
            &fp,
            budget,
            &meta,
            query_deadline,
        )?;
        return Ok(FindResponse {
            envelope,
            encoded_json,
            total_matched: found.len(),
        });
    }

    let fp = digest(&[
        fp.as_bytes(),
        branch_commit.as_deref().unwrap_or("").as_bytes(),
        dirty_snapshot.as_bytes(),
    ]);
    let start_cont = if retry_discovery {
        discovery
    } else {
        QueryContinuation::decode(request.cursor.as_deref(), &fp)?
    };

    // 3. Stages 2 & 3 — Streaming Execution + Merge + Snippet Loading under ONE `query_deadline`.
    let page_byte_target = budget.saturating_add(1024);
    let mut page_buf: Vec<(FindResultItem, QueryContinuation)> = Vec::new();
    let mut est_bytes = 0usize;
    let mut progress_cursor: Option<QueryContinuation> = Some(start_cont.clone());
    let mut stopped_early = false;
    let mut stopped_by_deadline = false;

    // Edges of a generation are wrong once a branch or the worktree differs from it:
    // such a query resolves the graph of the tree as it is now.
    let edge_query = matches!(
        request.subcommand,
        FindSubcommand::Refs
            | FindSubcommand::Callers
            | FindSubcommand::Callees
            | FindSubcommand::Impact
    );
    let needs_view =
        edge_query && base_open.is_some() && (overlay_open.is_some() || !live_dirty_set.is_empty());
    let mut view = None;
    if needs_view {
        let inputs = ViewInputs {
            request,
            base: base_open.as_ref(),
            overlay: overlay_open.as_ref(),
            candidates: &live_candidates,
            dirty: &live_dirty_set,
            extractor,
            started: query_started,
            deadline: query_deadline,
        };
        view = view_of_tree(&inputs, stage_hook, &mut |path| {
            push_unscanned_bounded(
                &mut unscanned_paths,
                &mut unscanned_seen,
                path.into(),
                MAX_UNSCANNED_REPORTED,
            );
        })?;
        if view.is_none() {
            stopped_by_deadline = true;
            stopped_early = true;
            push_unscanned_bounded(
                &mut unscanned_paths,
                &mut unscanned_seen,
                ".".into(),
                MAX_UNSCANNED_REPORTED,
            );
        }
    }
    if let Some(View { conn, .. }) = &view {
        let after = start_cont.after.clone();
        let no_dirty = BTreeSet::new();
        let mut ctx = DbPhaseCtx {
            exclusion: compiled_excl.as_ref(),
            guard_root,
            request,
            conn,
            source_label: VIEW_SOURCE,
            shadow: None,
            text_backend,
            live_dirty_set: &no_dirty,
            stale_paths: &mut stale_paths,
            dropped_stale: &mut dropped_stale,
            deadline: query_deadline,
            page_byte_target,
            page_buf: &mut page_buf,
            est_bytes: &mut est_bytes,
            progress_cursor: &mut progress_cursor,
            stopped_early: &mut stopped_early,
            stopped_by_deadline: &mut stopped_by_deadline,
            stage_hook,
            whose,
        };
        run_db_phase(&mut ctx, after, Source::Base)?;
    }

    if start_cont.source <= Source::Base
        && !needs_view
        && let Some(base) = &base_open
    {
        let initial_after = start_cont.after.clone();
        if start_cont.source == Source::Discovery {
            progress_cursor = Some(Source::Base.start());
        }
        let _ov_guard = overlay_open
            .as_ref()
            .and_then(|ov| SqliteDeadlineGuard::arm(&ov.conn, query_deadline));
        let mut shadow = OverlayShadowChecker::new(overlay_open.as_ref().map(|ov| &ov.conn));
        let mut ctx = DbPhaseCtx {
            exclusion: compiled_excl.as_ref(),
            guard_root,
            request,
            conn: &base.conn,
            source_label: "base",
            shadow: Some(&mut shadow),
            text_backend,
            live_dirty_set: &live_dirty_set,
            stale_paths: &mut stale_paths,
            dropped_stale: &mut dropped_stale,
            deadline: query_deadline,
            page_byte_target,
            page_buf: &mut page_buf,
            est_bytes: &mut est_bytes,
            progress_cursor: &mut progress_cursor,
            stopped_early: &mut stopped_early,
            stopped_by_deadline: &mut stopped_by_deadline,
            stage_hook,
            whose,
        };
        run_db_phase(&mut ctx, initial_after, Source::Base)?;
        if !stopped_early && !stopped_by_deadline {
            progress_cursor = Some(if overlay_open.is_some() {
                Source::Overlay.start()
            } else {
                Source::Live.start()
            });
        }
    }

    if !stopped_early
        && !stopped_by_deadline
        && !needs_view
        && start_cont.source <= Source::Overlay
        && let Some(ov) = &overlay_open
    {
        let initial_after = if start_cont.source == Source::Overlay {
            start_cont.after.clone()
        } else {
            None
        };
        if initial_after.is_none() {
            progress_cursor = Some(Source::Overlay.start());
        }
        let mut ctx = DbPhaseCtx {
            exclusion: compiled_excl.as_ref(),
            guard_root,
            request,
            conn: &ov.conn,
            source_label: "overlay",
            shadow: None,
            text_backend,
            live_dirty_set: &live_dirty_set,
            stale_paths: &mut stale_paths,
            dropped_stale: &mut dropped_stale,
            deadline: query_deadline,
            page_byte_target,
            page_buf: &mut page_buf,
            est_bytes: &mut est_bytes,
            progress_cursor: &mut progress_cursor,
            stopped_early: &mut stopped_early,
            stopped_by_deadline: &mut stopped_by_deadline,
            stage_hook,
            whose,
        };
        run_db_phase(&mut ctx, initial_after, Source::Overlay)?;
        if !stopped_early && !stopped_by_deadline {
            progress_cursor = Some(Source::Live.start());
        }
    }

    if !stopped_early
        && !stopped_by_deadline
        && !needs_view
        && let Some(wt) = request.worktree_root.as_deref()
    {
        let mut live_deadline = Deadline {
            at: query_deadline
                .at
                .min(query_started + Duration::from_millis(request.max_live_ms.max(1))),
            clock,
        };
        let live_re = if request.is_regex && !request.query.is_empty() {
            Some(Regex::new(&request.query).map_err(|e| {
                bilingual_error(
                    ErrorCode::InvalidInput,
                    "find_invalid_regex",
                    &format!("invalid regular expression: {e}"),
                    &format!("無效的正規表示式：{e}"),
                )
            })?)
        } else {
            None
        };
        let resume = if start_cont.source == Source::Live {
            start_cont.after.as_ref()
        } else {
            None
        };
        if resume.is_none() {
            progress_cursor = Some(Source::Live.start());
        }
        let mut walk = if index_absent || !wt.join(".git").exists() {
            stage_hook(QueryStage::Discovery, "walk_worktree");
            Some(WorktreeWalk::new(
                wt,
                compiled_excl.as_ref().expect("worktree exclusions"),
                resume,
                live_deadline,
            ))
        } else {
            None
        };
        let first = resume.map_or(0, |k| {
            live_candidates.partition_point(|p| p < &k.path || (p == &k.path && k.skip == 0))
        });
        let mut dirty = live_candidates.into_iter().skip(first);
        for file_idx in 0..=request.max_live_files.max(1) {
            let next = if let Some(walk) = &mut walk {
                let next = walk.next_file()?;
                // Carry the portable replay allowance through scanning, merge
                // and packing so the first file can actually reach the caller.
                query_deadline.at += walk.deadline.at - live_deadline.at;
                live_deadline = walk.deadline;
                if let Some(key) = walk.checkpoint.take() {
                    progress_cursor = Some(Source::Live.after(key));
                }
                if walk.timed_out {
                    stopped_by_deadline = true;
                    push_unscanned_bounded(
                        &mut unscanned_paths,
                        &mut unscanned_seen,
                        ".".into(),
                        MAX_UNSCANNED_REPORTED,
                    );
                    break;
                }
                next
            } else {
                dirty.next().map(|path| SourceResumeKey {
                    path,
                    ..Default::default()
                })
            };
            let Some(file_key) = next else { break };
            let rel = &file_key.path;
            // Only a cursor inside a file needs its content version stamp.
            let file_done = || {
                Source::Live.after(SourceResumeKey {
                    tie: String::new(),
                    ..file_key.clone()
                })
            };
            if file_idx >= request.max_live_files.max(1) || live_deadline.expired() {
                push_unscanned_bounded(
                    &mut unscanned_paths,
                    &mut unscanned_seen,
                    rel.clone(),
                    MAX_UNSCANNED_REPORTED,
                );
                stopped_early = true;
                break;
            }
            stage_hook(QueryStage::Execution, rel);
            match scan_single_live_file(
                wt,
                rel,
                if request.include_symbols && request.subcommand == FindSubcommand::Text {
                    "search"
                } else {
                    request.subcommand.as_str()
                },
                &request.query,
                live_re.as_ref(),
                extractor,
                live_deadline,
            )? {
                LiveFileScan::Failed => {
                    push_unscanned_bounded(
                        &mut unscanned_paths,
                        &mut unscanned_seen,
                        rel.clone(),
                        MAX_UNSCANNED_REPORTED,
                    );
                    progress_cursor = Some(file_done());
                }
                LiveFileScan::TimedOut => {
                    push_unscanned_bounded(
                        &mut unscanned_paths,
                        &mut unscanned_seen,
                        rel.clone(),
                        MAX_UNSCANNED_REPORTED,
                    );
                    stopped_by_deadline = true;
                    stopped_early = true;
                    break;
                }
                LiveFileScan::Done(mut items) => {
                    if request.include_symbols {
                        // Prefer the definition when its source line also matches literally.
                        items.sort_by_key(|item| (item.line, item.name.is_none()));
                        items.dedup_by_key(|item| item.line);
                    }
                    sort_and_dedup_live_file_items(&mut items);
                    let total_in_file = items.len();
                    let mut file_completed = true;
                    for (sub_idx, item) in items.into_iter().enumerate() {
                        // Live results are confidence-first. The sorted ordinal is
                        // monotone even when a lower-confidence line sorts later.
                        if resume.is_some_and(|k| k.path == *rel && sub_idx < k.skip) {
                            continue;
                        }
                        if !request.keeps(&item) {
                            continue;
                        }
                        stage_hook(QueryStage::Merge, &item.path);
                        if live_deadline.expired() {
                            push_unscanned_bounded(
                                &mut unscanned_paths,
                                &mut unscanned_seen,
                                rel.clone(),
                                MAX_UNSCANNED_REPORTED,
                            );
                            stopped_by_deadline = true;
                            stopped_early = true;
                            file_completed = false;
                            break;
                        }
                        let item_cursor = if sub_idx + 1 == total_in_file {
                            file_done()
                        } else {
                            Source::Live.after(SourceResumeKey {
                                line: item.line,
                                skip: sub_idx + 1,
                                ..file_key.clone()
                            })
                        };
                        est_bytes += estimate_item_bytes(&item);
                        page_buf.push((item, item_cursor.clone()));
                        progress_cursor = Some(item_cursor);
                        // Leave headroom for encoding the accumulated rows.
                        if est_bytes > page_byte_target
                            || query_deadline
                                .at
                                .saturating_duration_since(query_deadline.now())
                                < Duration::from_micros(25 * page_buf.len() as u64)
                        {
                            stopped_early = true;
                            file_completed = false;
                            break;
                        }
                    }
                    if !file_completed {
                        break;
                    }
                    progress_cursor = Some(file_done());
                }
            }
        }
    }

    // A time limit never yields an empty list while the index can still be read.
    let timed_out = stopped_by_deadline;
    if timed_out
        && page_buf.is_empty()
        && request.cursor.is_none()
        && let Some(base) = &base_open
    {
        let mut changed = live_dirty_set.clone();
        if let Some(ov) = &overlay_open {
            changed.extend(indexed_paths(&ov.conn).unwrap_or_default());
        }
        let limits = (page_byte_target, clock.is_none());
        page_buf = read_after_limit(request, &base.conn, &changed, text_backend, limits, whose)?
            .into_iter()
            .map(|item| (item, start_cont.clone()))
            .collect();
    }
    let cut = timed_out.then(|| {
        view.as_ref()
            .map(|v| &v.conn)
            .or_else(|| base_open.as_ref().map(|b| &b.conn))
            .and_then(|conn| about(conn, request))
    });
    let cut = cut.map(|about| Cut::new(request.subcommand, about));

    let exhausted = !stopped_early && !stopped_by_deadline;
    let (mut gaps, unresolved): (Vec<Gap>, _) = assess(
        &Assessment {
            subcommand: request.subcommand,
            query: &request.query,
            index_state: &index_state,
            empty_answer: page_buf.is_empty() && request.cursor.is_none(),
            base: base_open.as_ref(),
            overlay: overlay_open.as_ref(),
            view: view.as_ref(),
            base_behind,
            changes_unchecked,
        },
        query_deadline,
    );
    if literal {
        gaps.retain(|gap| *gap != Gap::DroppedText);
        gaps.insert(0, Gap::LiteralSearch);
    }
    if page_buf.is_empty()
        && exhausted
        && request.cursor.is_none()
        && matches!(
            request.subcommand,
            FindSubcommand::Symbol | FindSubcommand::Related | FindSubcommand::Outline
        )
        && ((base_open.is_some() && structure == "unsupported_language")
            || request.path_prefix.as_deref().is_some_and(|p| {
                std::path::Path::new(p).extension().is_some()
                    && TreeSitterExtractor::detect_language(p).is_none()
            }))
    {
        gaps.push(Gap::UnsupportedLanguage);
    }
    let total_matched = page_buf.len();
    // Filter only the cache warning, after discovery, shadowing and paging.
    // File searches match paths. Other queries can name a cache via --path.
    let files = request.subcommand == FindSubcommand::Files;
    let pattern = (files && request.is_regex)
        .then(|| Regex::new(&request.query).ok())
        .flatten();
    let relevant = |path: &String| {
        !crate::exclusions::is_cache_path(path)
            || request.keeps_path(path)
                && if files {
                    pattern
                        .as_ref()
                        .map_or_else(|| path.contains(&request.query), |re| re.is_match(path))
                } else {
                    request.path_prefix.is_some()
                }
    };
    stale_paths.retain(relevant);
    let mut reported = unscanned_paths.clone();
    reported.retain(relevant);
    let meta = EnvelopeMeta {
        index_state,
        index_commit,
        branch_commit,
        base_behind,
        stale_paths: stale_paths.into_iter().collect(),
        unscanned_paths: reported,
        dropped_stale,
        live_partial: !unscanned_paths.is_empty() || stopped_by_deadline,
        structure,
        gaps,
        omitted: crate::query_complete::omitted(
            request.subcommand,
            base_open.as_ref(),
            overlay_open.as_ref(),
        ),
        unresolved,
        cut,
    };
    let (envelope, encoded_json) = pack_page_envelope(
        &page_buf,
        progress_cursor.as_ref().or(Some(&start_cont)),
        exhausted,
        &fp,
        budget,
        &meta,
        query_deadline,
    )?;
    Ok(FindResponse {
        envelope,
        encoded_json,
        total_matched,
    })
}
