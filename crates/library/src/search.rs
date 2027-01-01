mod config;
mod location;
mod passage;

use crate::embed::{EmbedKind, Embedder, VectorIndex, VectorIndexCache};
use crate::ingest::pdf_detect::Tier2Reason;
use crate::keyword::{KeywordBackend, KeywordHit};
use crate::{Registry, error, field};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::time::Instant;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{StorePort, StoredRecord};

pub const DEFAULT_K: usize = 10;
pub const MAX_K: usize = 50;
pub const DEFAULT_BYTE_BUDGET: usize = 8000;
pub const CANDIDATE_LIMIT: usize = 50;
pub const MAX_QUERY_BYTES: usize = 1024;
// Text-only fallback, calibrated on paraphrases and unrelated questions
// with the bundled embedding recipe. A lexical match need not reach it.
const MIN_TEXT_SIMILARITY: f64 = 0.70;

fn bilingual(code: ErrorCode, reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code,
        message: format!("{en} / {zh}"),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.to_owned()))]),
    }
}

fn db_err(e: impl std::fmt::Display) -> WeftonError {
    error(ErrorCode::IoError, e.to_string())
}

pub use config::{FindConfig, FindMode, FindScope, KeywordBackendChoice};

#[derive(Clone, Debug)]
pub struct HybridFindRequest {
    pub query: String,
    pub scope: FindScope,
    pub libraries: Vec<String>,
    pub project: Option<String>,
    pub k: usize,
    pub byte_budget: usize,
    pub mode: FindMode,
}

impl HybridFindRequest {
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            scope: FindScope::Default,
            libraries: Vec::new(),
            project: None,
            k: DEFAULT_K,
            byte_budget: DEFAULT_BYTE_BUDGET,
            mode: FindMode::Hybrid,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HybridLibraryReport {
    pub id: String,
    pub scope: String,
    pub status: String,
    pub vector: String,
    pub keyword_backend: String,
    pub keyword_fallback: Option<String>,
}

// Question words should not dominate a short, otherwise unrelated section.
fn common(word: &str) -> bool {
    const COMMON: &[&str] = &[
        "a", "an", "and", "are", "as", "at", "be", "by", "can", "did", "do", "does", "for", "from",
        "how", "i", "in", "is", "it", "its", "my", "of", "on", "or", "that", "the", "then", "this",
        "to", "was", "were", "what", "when", "where", "which", "who", "with", "would", "please",
        "give", "many", "much", "請問", "什麼", "多少", "幾個", "如何", "可以", "的是", "一個",
        "我要", "依序", "兩個", "整數",
    ];
    COMMON.contains(&word)
}

#[derive(Clone, Debug, PartialEq)]
pub struct HybridHit {
    pub library: String,
    pub scope: String,
    pub path: String,
    pub line_start: i64,
    pub line_end: i64,
    pub heading_path: String,
    pub score: f64,
    pub keyword_score: f64,
    pub vector_score: f64,
    /// Cosine of the query and this hit, not scaled against the other hits:
    /// relative scores alone cannot establish whether a result fits.
    pub similarity: Option<f64>,
    pub snippet: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HybridFindResult {
    pub query: String,
    pub mode: FindMode,
    pub keyword_weight: f64,
    pub vector_weight: f64,
    pub libraries: Vec<HybridLibraryReport>,
    pub hits: Vec<HybridHit>,
    pub truncated: usize,
    pub ms: u128,
    /// One bilingual line for a weak match, incomplete search or keyword-only ranking.
    pub notice: Option<String>,
}

impl HybridFindResult {
    pub fn json(&self) -> Value {
        self.json_with_ms(true)
    }

    pub fn json_deterministic(&self) -> Value {
        self.json_with_ms(false)
    }

    pub fn json_legacy(&self) -> Value {
        let results: Vec<Value> = self
            .hits
            .iter()
            .map(|h| {
                json!({
                    "library": h.library,
                    "scope": h.scope,
                    "path": h.path,
                    "heading_path": h.heading_path,
                    "line_start": h.line_start,
                    "line_end": h.line_end,
                    "score": h.score,
                    "similarity": h.similarity,
                    "snippet": h.snippet,
                })
            })
            .collect();
        let mut root = serde_json::Map::new();
        root.insert("query".into(), json!(self.query));
        root.insert("results".into(), Value::Array(results));
        if let Some(notice) = &self.notice {
            root.insert("notice".into(), json!(notice));
        }
        Value::Object(root)
    }

    fn json_with_ms(&self, include_ms: bool) -> Value {
        let libs: Vec<Value> = self
            .libraries
            .iter()
            .map(|l| {
                let mut obj = serde_json::Map::new();
                obj.insert("id".into(), json!(l.id));
                obj.insert("scope".into(), json!(l.scope));
                obj.insert("status".into(), json!(l.status));
                obj.insert("vector".into(), json!(l.vector));
                obj.insert("keyword_backend".into(), json!(l.keyword_backend));
                if let Some(fb) = &l.keyword_fallback {
                    obj.insert("keyword_fallback".into(), json!(fb));
                }
                Value::Object(obj)
            })
            .collect();
        let hits: Vec<Value> = self
            .hits
            .iter()
            .map(|h| {
                json!({
                    "library": h.library,
                    "scope": h.scope,
                    "path": h.path,
                    "line_start": h.line_start,
                    "line_end": h.line_end,
                    "heading_path": h.heading_path,
                    "score": h.score,
                    "keyword_score": h.keyword_score,
                    "vector_score": h.vector_score,
                    "similarity": h.similarity,
                    "snippet": h.snippet,
                })
            })
            .collect();
        let mut root = serde_json::Map::new();
        root.insert("query".into(), json!(self.query));
        root.insert("mode".into(), json!(self.mode.as_str()));
        root.insert(
            "weights".into(),
            json!({
                "keyword_weight": self.keyword_weight,
                "vector_weight": self.vector_weight,
            }),
        );
        root.insert("libraries".into(), Value::Array(libs));
        // Single canonical hits array: the duplicate `results` key cost
        // a second copy of every hit on the wire.
        root.insert("hits".into(), Value::Array(hits));
        root.insert("truncated".into(), json!(self.truncated));
        if let Some(notice) = &self.notice {
            root.insert("notice".into(), json!(notice));
        }
        if include_ms {
            root.insert("ms".into(), json!(self.ms));
        }
        Value::Object(root)
    }
}

struct Candidate {
    library: String,
    scope: String,
    chunk_id: i64,
    path: String,
    line_start: i64,
    line_end: i64,
    heading_path: String,
    snippet: String,
    raw_kw: Option<f64>,
    raw_vec: Option<f64>,
    mtime_ns: i64,
    filename_tier: u8,
    filename_overlap: f64,
}

fn scope_matches(record_scope: &str, scope: FindScope, project: Option<&str>) -> bool {
    match scope {
        // `All` means every project's library. It is only reachable from
        // the host-side controlling leader and the human CLI: the agent
        // interface refuses it for launched agents before the engine is
        // ever called for launched agents, and the sandbox channel pins
        // Default host-side.
        FindScope::All => true,
        FindScope::Global => record_scope == "global",
        FindScope::Project => project.is_some_and(|p| record_scope == format!("project:{p}")),
        FindScope::Default => {
            record_scope == "global"
                || project.is_some_and(|p| record_scope == format!("project:{p}"))
        }
    }
}

/// Authorization for an explicitly named library: the requested scope itself
/// decides, exactly like the unfiltered listing path. A `project:<owner>`
/// library needs the matching project under Default/Project (and a global
/// scope never admits a project library); only the host-only `All` scope
/// admits every project, and launched agents can never select it.
fn project_authorized(
    record_scope: &str,
    scope: FindScope,
    project: Option<&str>,
) -> Result<(), WeftonError> {
    if !scope_matches(record_scope, scope, project) {
        return Err(bilingual(
            ErrorCode::Forbidden,
            "library_scope_forbidden",
            "this library is not readable in the current scope",
            "目前範圍無法讀取此資料庫",
        ));
    }
    Ok(())
}

fn has_table(conn: &Connection, table: &str) -> Result<bool, WeftonError> {
    conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name=?1",
        [table],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
    .map_err(db_err)
}

fn has_schema_part(conn: &Connection, part: &str) -> Result<bool, WeftonError> {
    if !has_table(conn, "schema_parts")? {
        return Ok(false);
    }
    conn.query_row(
        "SELECT count(*) FROM schema_parts WHERE part=?1",
        [part],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
    .map_err(db_err)
}

struct ChunkMeta {
    path: String,
    heading_path: String,
    line_start: i64,
    line_end: i64,
    text: String,
}

fn load_chunk_meta(
    conn: &Connection,
    chunk_id: i64,
    keyword: Option<&KeywordHit>,
) -> Result<Option<ChunkMeta>, WeftonError> {
    // A vector can retrieve an invisible PDF text layer even when the page
    // lookup skipped it. Only the later page reading, which replaces that
    // chunk and its tier2_reason, can stand in for the visible page.
    let mut meta = conn
        .query_row(
            "SELECT path, heading_path, line_start, line_end, substr(text,1,8192)
             FROM chunks WHERE id=?1 AND json_extract(meta,'$.tier2_reason') IS NOT ?2",
            (chunk_id, Tier2Reason::HiddenTextLayer.as_str()),
            |r| {
                Ok(ChunkMeta {
                    path: r.get(0)?,
                    heading_path: r.get(1)?,
                    line_start: r.get(2)?,
                    line_end: r.get(3)?,
                    text: r.get(4)?,
                })
            },
        )
        .optional()
        .map_err(db_err)?;
    if let Some(chunk) = &mut meta {
        // Only expand a keyword citation that belongs to this source range.
        // Replacing a mismatched excerpt would make bad evidence look valid.
        if let Some(hit) = keyword
            && (hit.path != chunk.path
                || hit.heading_path != chunk.heading_path
                || hit.line_start != chunk.line_start
                || hit.line_end != chunk.line_end
                || !chunk.text.contains(&hit.snippet))
        {
            return Ok(None);
        }
        location::with_notes(conn, chunk_id, chunk).map_err(db_err)?;
    }
    Ok(meta)
}

fn min_max_normalize(values: &[Option<f64>]) -> Vec<f64> {
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for v in values.iter().flatten() {
        if *v < min_v {
            min_v = *v;
        }
        if *v > max_v {
            max_v = *v;
        }
    }
    if !min_v.is_finite() || !max_v.is_finite() {
        return vec![0.0; values.len()];
    }
    let span = max_v - min_v;
    values
        .iter()
        .map(|opt| match opt {
            None => 0.0,
            Some(v) if span > 0.0 => (*v - min_v) / span,
            Some(_) => 1.0,
        })
        .collect()
}

impl Registry {
    fn resolve_hybrid_records(
        &self,
        request: &HybridFindRequest,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        if !request.libraries.is_empty() {
            let mut out = Vec::with_capacity(request.libraries.len());
            for id in &request.libraries {
                if !crate::valid_id(id) {
                    return Err(bilingual(
                        ErrorCode::InvalidInput,
                        "library_id_invalid",
                        "invalid library id",
                        "資料庫編號無效",
                    ));
                }
                let record = self.store.get("libraries", id)?.ok_or_else(|| {
                    bilingual(
                        ErrorCode::NotFound,
                        "library_not_found",
                        "library not found",
                        "找不到資料庫",
                    )
                })?;
                let rec_scope = field(&record, "scope").unwrap_or("global");
                project_authorized(rec_scope, request.scope, request.project.as_deref())?;
                if !out.iter().any(|r: &StoredRecord| r.id == record.id) {
                    out.push(record);
                }
            }
            return Ok(out);
        }
        if !self.data.is_dir() {
            return Ok(Vec::new());
        }
        let all = self.list(None)?;
        Ok(all
            .into_iter()
            .filter(|r| {
                let rec_scope = field(r, "scope").unwrap_or("global");
                scope_matches(rec_scope, request.scope, request.project.as_deref())
            })
            .collect())
    }

    pub fn hybrid_find(
        &self,
        backend: &dyn KeywordBackend,
        embedder: Option<&dyn Embedder>,
        mut cache: Option<&mut VectorIndexCache>,
        request: &HybridFindRequest,
    ) -> Result<HybridFindResult, WeftonError> {
        let start = Instant::now();
        let query = request.query.trim();
        if query.is_empty() {
            return Err(bilingual(
                ErrorCode::InvalidInput,
                "query_required",
                "a non-empty query is required",
                "需要非空的查詢",
            ));
        }
        if query.len() > MAX_QUERY_BYTES {
            return Err(bilingual(
                ErrorCode::LimitExceeded,
                "query_too_large",
                "query is too large",
                "查詢過大",
            ));
        }
        let cfg = FindConfig::load(&self.data)?;
        if request.k == 0 {
            return Err(bilingual(
                ErrorCode::InvalidInput,
                "k_invalid",
                "k must be at least 1",
                "k 至少為 1",
            ));
        }
        let k = request.k.clamp(1, MAX_K);
        let records = self.resolve_hybrid_records(request)?;
        // Every find looks at the pending-cleanup mark first: when it
        // stands and no index is running, this find finishes the
        // cleanup before it reads. A busy folder is left for the
        // next open; the hits below are judged at read time anyway.
        for record in &records {
            let lib_dir = self.data.join("libraries").join(&record.id);
            if lib_dir.join("library.db").is_file()
                && crate::ingest::pending_purge_marked(&lib_dir).unwrap_or(false)
                && let Ok(_lock) = crate::ingest::acquire_index_lock(
                    &lib_dir,
                    &record.id,
                    std::time::Duration::ZERO,
                )
            {
                let _ = self.finish_pending_purge(&lib_dir, Some(backend));
            }
        }
        // The list as it stands now: a file loses its hits at once when
        // the list changes, before any reindex. An unreadable list fails
        // the find closed, never open.
        let protection = wefton_code_index::exclusions::ExclusionEngine::compile(
            &wefton_code_index::exclusions::ExclusionConfig {
                data_dir: Some(self.data.clone()),
                ..Default::default()
            },
        )?;
        let roots: HashMap<&str, std::path::PathBuf> = records
            .iter()
            .filter_map(|record| {
                field(record, "root")
                    .map(|root| (record.id.as_str(), std::path::PathBuf::from(root)))
            })
            .collect();

        let default_ort = if request.mode != FindMode::Keyword && embedder.is_none() {
            crate::embed::cached_default_ort_present(&self.data)
        } else {
            None
        };
        let active_embedder: Option<&dyn Embedder> = embedder.or(default_ort.as_deref());
        let location = location::Location::parse(query);
        let mut query_vec: Option<Vec<f32>> = None;
        let mut embedder_unavailable = false;
        if request.mode != FindMode::Keyword {
            let subject = location.as_ref().and_then(|loc| loc.subject(query));
            match active_embedder {
                Some(emb) => {
                    match emb.embed(&[subject.as_deref().unwrap_or(query)], EmbedKind::Query) {
                        Ok(mut vecs) if !vecs.is_empty() => {
                            query_vec = Some(vecs.swap_remove(0));
                        }
                        _ => {
                            embedder_unavailable = true;
                        }
                    }
                }
                None => {
                    embedder_unavailable = true;
                }
            }
        }
        let recipe_filter = active_embedder.map(|e| e.recipe());
        // Distinct query tokens for the explicit file-name priority tier.
        let query_tokenize: crate::keyword::Tokenize =
            backend.tokenize_fn().unwrap_or(|s: &str| {
                s.split(|c: char| !c.is_alphanumeric())
                    .filter(|w| !w.is_empty())
                    .map(|w| w.to_lowercase())
                    .collect()
            });
        let mut query_tokens: Vec<String> = Vec::new();
        for token in query_tokenize(query) {
            if !query_tokens.contains(&token) {
                query_tokens.push(token);
            }
        }
        let terms = passage::Query::new(query, &query_tokens, query_tokenize);
        let filename_tier_of = |path: &str| crate::keyword::filename_tier(query, path);
        let filename_overlap_of =
            |path: &str| crate::keyword::filename_match_score(path, &query_tokens, query_tokenize);

        let mut lib_reports = Vec::with_capacity(records.len());
        let mut unindexed = Vec::new();
        let mut media_match = false;
        let mut candidates: Vec<Candidate> = Vec::new();
        let mut index_map: HashMap<(String, i64), usize> = HashMap::new();

        for record in &records {
            let scope = field(record, "scope").unwrap_or("global").to_owned();
            let status = field(record, "status").unwrap_or("registered").to_owned();
            let lib_dir = self.data.join("libraries").join(&record.id);
            let db_path = lib_dir.join("library.db");
            if !db_path.is_file() {
                unindexed.push(record.id.clone());
                let fallback = if cfg.keyword_backend == KeywordBackendChoice::Tantivy {
                    Some("tantivy_unbuilt".to_owned())
                } else {
                    None
                };
                let vector_state = if request.mode == FindMode::Keyword {
                    "empty"
                } else if embedder_unavailable {
                    "unavailable"
                } else {
                    "empty"
                };
                lib_reports.push(HybridLibraryReport {
                    id: record.id.clone(),
                    scope,
                    status,
                    vector: vector_state.to_owned(),
                    keyword_backend: "fts5".to_owned(),
                    keyword_fallback: fallback,
                });
                continue;
            }
            let conn = Connection::open_with_flags(
                &db_path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .map_err(db_err)?;
            wefton_storage::st_store::check_library_db_readable(
                &conn,
                std::time::Duration::from_secs(10),
            )?;
            let _ = conn.busy_timeout(std::time::Duration::from_secs(2));

            // Read scores, locations and passages from one SQLite snapshot.
            let conn = conn.unchecked_transaction().map_err(db_err)?;

            // File mtimes break equal-score ties toward the newer revision.
            let mut times = has_table(&conn, "files")?
                .then(|| conn.prepare("SELECT mtime_ns FROM files WHERE path=?1 LIMIT 1"))
                .transpose()
                .map_err(db_err)?;
            let mut mtime = |path: &str| -> Result<i64, WeftonError> {
                let Some(stmt) = times.as_mut() else {
                    return Ok(0);
                };
                Ok(stmt
                    .query_row([path], |r| r.get(0))
                    .optional()
                    .map_err(db_err)?
                    .unwrap_or(0))
            };
            let has_tantivy_part = has_schema_part(&conn, crate::keyword::TANTIVY_SCHEMA_PART)?;
            let chunk_count: i64 = conn
                .query_row("SELECT count(*) FROM chunks", [], |r| r.get(0))
                .unwrap_or(0);
            let wants_tantivy = match cfg.keyword_backend {
                KeywordBackendChoice::Tantivy => true,
                KeywordBackendChoice::Fts5 => false,
                KeywordBackendChoice::Auto => {
                    (chunk_count.max(0) as usize) > crate::keyword::tantivy_auto_threshold()
                }
            };
            let mut active_kw_backend = "fts5".to_owned();
            let mut fallback: Option<String> = None;

            // A numbered location restricts every source of hits, including
            // perfect vector matches and keyword hits in unrelated documents,
            // when it names only a position or when that position has no
            // matching chunk. A topic query for an existing position instead
            // leads with the position and still cites topic matches elsewhere.
            let locations = match &location {
                Some(loc) if loc.numbered() || request.mode != FindMode::Vector => {
                    loc.candidates(&conn).map_err(db_err)?
                }
                _ => Vec::new(),
            };
            let strict = location
                .as_ref()
                .is_some_and(|loc| loc.numbered() && (loc.position_only() || locations.is_empty()));
            let in_scope = |id| !strict || locations.iter().any(|&(candidate, _)| candidate == id);

            if request.mode != FindMode::Vector {
                let mut kw_hits: Option<Vec<crate::keyword::KeywordHit>> = None;
                if wants_tantivy {
                    if let Some(tok) = backend.tokenize_fn() {
                        if has_tantivy_part {
                            let tb =
                                crate::keyword::TantivyBackend::new(lib_dir.join("tantivy"), tok);
                            // Backend-switch staleness: a Tantivy index built
                            // before later FTS5-only edits is smaller than the
                            // chunk table. Serve FTS5 with a stale marker
                            // instead of silently hiding the new rows.
                            let live = tb.live_doc_count().map_err(db_err)?;
                            let expected = chunk_count.max(0) as u64;
                            if live.is_some_and(|n| n != expected) {
                                fallback = Some("tantivy_stale".to_owned());
                            } else {
                                match tb.search(&conn, &terms.words, CANDIDATE_LIMIT) {
                                    Ok(hits) => {
                                        active_kw_backend = "tantivy".to_owned();
                                        kw_hits = Some(hits);
                                    }
                                    Err(_) => {
                                        fallback = Some("tantivy_corrupt".to_owned());
                                    }
                                }
                            }
                        } else {
                            fallback = Some("tantivy_unbuilt".to_owned());
                        }
                    } else {
                        fallback = Some("tantivy_unavailable".to_owned());
                    }
                }
                if kw_hits.is_none() {
                    if has_table(&conn, "chunks_fts")? {
                        kw_hits = Some(
                            backend
                                .search(&conn, &terms.words, CANDIDATE_LIMIT)
                                .map_err(db_err)?,
                        );
                    } else {
                        // Upgrade path: chunks predate the FTS table and the
                        // read-only find contract cannot build it.
                        kw_hits = Some(
                            crate::keyword::like_keyword_search(
                                &conn,
                                backend.tokenize_fn(),
                                &terms.words,
                                CANDIDATE_LIMIT,
                            )
                            .map_err(db_err)?,
                        );
                        if fallback.is_none() {
                            fallback = Some("fts5_unindexed".to_owned());
                        }
                    }
                }
                let mut scores = kw_hits
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|h| in_scope(h.chunk_id))
                    .map(|h| (h.chunk_id, (h.score, Some(h))))
                    .collect::<BTreeMap<_, _>>();
                let best = scores.values().map(|v| v.0).fold(0.0, f64::max);
                let scale = if best > 0.0 { best } else { 1.0 };
                for &(id, weight) in &locations {
                    scores.entry(id).or_default().0 += scale * weight;
                }
                for (chunk_id, (mut score, hit)) in scores {
                    let Some(meta) = load_chunk_meta(&conn, chunk_id, hit.as_ref())? else {
                        continue;
                    };
                    if let Some(loc) = &location
                        && loc.accepts(&meta.path)
                    {
                        if meta.text.trim().is_empty() {
                            continue;
                        }
                        if loc.structural() && meta.text.contains("| ---") {
                            score += scale;
                        }
                    }
                    let key = (record.id.clone(), chunk_id);
                    index_map.insert(key, candidates.len());
                    candidates.push(Candidate {
                        library: record.id.clone(),
                        scope: scope.clone(),
                        chunk_id,
                        mtime_ns: mtime(&meta.path)?,
                        filename_tier: filename_tier_of(&meta.path),
                        filename_overlap: filename_overlap_of(&meta.path),
                        path: meta.path,
                        line_start: meta.line_start,
                        line_end: meta.line_end,
                        heading_path: meta.heading_path,
                        snippet: meta.text,
                        raw_kw: Some(score),
                        raw_vec: None,
                    });
                }
            }

            let vector_state = if request.mode == FindMode::Keyword {
                let (vcount, _) = crate::embed::vector_summary(&conn)?;
                if vcount == 0 { "empty" } else { "ok" }
            } else if let Some(qvec) = query_vec.as_deref() {
                let loaded_index: VectorIndex;
                let idx_ref: &VectorIndex = match cache.as_deref_mut() {
                    Some(c) => c.get_or_load(&db_path, &conn, recipe_filter)?,
                    None => {
                        loaded_index = match recipe_filter {
                            Some(r) => VectorIndex::load_for_recipe(&conn, r)?,
                            None => VectorIndex::load(&conn)?,
                        };
                        &loaded_index
                    }
                };
                // Media vectors live in their own table; fuse the best
                // per-file media hit into the same candidate pool so an
                // indexed image or clip is findable through this path.
                let mut media_hit_added = false;
                if let Ok(media_index) = crate::media::MediaIndex::load(&conn) {
                    for hit in media_index.search(qvec, CANDIDATE_LIMIT) {
                        if !in_scope(hit.chunk_id) {
                            continue;
                        }
                        media_hit_added = true;
                        // A text similarity floor does not apply to sound or images.
                        media_match |= hit.score > 0.0;
                        let key = (record.id.clone(), hit.chunk_id);
                        if let Some(&existing) = index_map.get(&key) {
                            if candidates[existing].raw_vec.is_none() {
                                candidates[existing].raw_vec = Some(f64::from(hit.score));
                            }
                        } else if let Some(meta) = load_chunk_meta(&conn, hit.chunk_id, None)? {
                            let mtime_ns = mtime(&meta.path)?;
                            let filename_tier = filename_tier_of(&meta.path);
                            let filename_overlap = filename_overlap_of(&meta.path);
                            let i = candidates.len();
                            candidates.push(Candidate {
                                library: record.id.clone(),
                                scope: scope.clone(),
                                chunk_id: hit.chunk_id,
                                path: meta.path,
                                line_start: meta.line_start,
                                line_end: meta.line_end,
                                heading_path: meta.heading_path,
                                snippet: meta.text,
                                raw_kw: None,
                                raw_vec: Some(f64::from(hit.score)),
                                mtime_ns,
                                filename_tier,
                                filename_overlap,
                            });
                            index_map.insert(key, i);
                        }
                    }
                }
                if idx_ref.is_empty() && !media_hit_added {
                    "empty"
                } else {
                    for (chunk_id, cos) in idx_ref.search(qvec, CANDIDATE_LIMIT) {
                        if !in_scope(chunk_id) {
                            continue;
                        }
                        let key = (record.id.clone(), chunk_id);
                        if let Some(&existing) = index_map.get(&key) {
                            // A picture or a sound keeps the score of what is
                            // in it, not of the text of its file name.
                            candidates[existing].raw_vec.get_or_insert(f64::from(cos));
                        } else if let Some(meta) = load_chunk_meta(&conn, chunk_id, None)? {
                            let mtime_ns = mtime(&meta.path)?;
                            let filename_tier = filename_tier_of(&meta.path);
                            let filename_overlap = filename_overlap_of(&meta.path);
                            let i = candidates.len();
                            candidates.push(Candidate {
                                library: record.id.clone(),
                                scope: scope.clone(),
                                chunk_id,
                                path: meta.path,
                                line_start: meta.line_start,
                                line_end: meta.line_end,
                                heading_path: meta.heading_path,
                                snippet: meta.text,
                                raw_kw: None,
                                raw_vec: Some(f64::from(cos)),
                                mtime_ns,
                                filename_tier,
                                filename_overlap,
                            });
                            index_map.insert(key, i);
                        }
                    }
                    "ok"
                }
            } else {
                "unavailable"
            };

            lib_reports.push(HybridLibraryReport {
                id: record.id.clone(),
                scope,
                status,
                vector: vector_state.to_owned(),
                keyword_backend: active_kw_backend,
                keyword_fallback: fallback,
            });
        }

        // Withhold hits the person's list names now, silently: a find
        // never reports how much it withheld.
        candidates.retain(|candidate| {
            roots.get(candidate.library.as_str()).is_some_and(|root| {
                protection
                    .classify_protected(root, &candidate.path)
                    .is_none()
            })
        });

        // Scanned pages awaiting transcription have vectors of an empty
        // prompt. They cannot supply a passage or establish relevance.
        candidates.retain(|c| !c.snippet.trim().is_empty());
        if let Some(loc) = &location {
            candidates.retain(|c| loc.permits(&c.path, &c.heading_path));
        }
        let mut close = media_match;
        let mut kw_norm =
            min_max_normalize(&candidates.iter().map(|c| c.raw_kw).collect::<Vec<_>>());
        for (c, score) in candidates.iter().zip(&mut kw_norm) {
            // Min-max scaling gives even an unrelated winner 1.0. Check
            // support before scaling and keep explicit filenames searchable.
            let lexical = c.raw_kw.is_some()
                && (c.filename_tier > 0
                    || terms.strong_words(&c.snippet, &c.heading_path, &c.path)
                    || location
                        .as_ref()
                        .is_some_and(|loc| loc.accepts(&c.path) && loc.structural()));
            if !lexical {
                *score *= 0.2;
            }
            close |= lexical || c.raw_vec.is_some_and(|score| score >= MIN_TEXT_SIMILARITY);
        }
        let checked =
            request.mode != FindMode::Vector || lib_reports.iter().any(|r| r.vector == "ok");
        let no_match =
            checked && !close && (unindexed.is_empty() || unindexed.len() < records.len());
        if no_match {
            candidates.clear();
        }

        let vec_raw: Vec<Option<f64>> = candidates.iter().map(|c| c.raw_vec).collect();
        let vec_norm = min_max_normalize(&vec_raw);

        let mut scored: Vec<(HybridHit, i64, u8, f64)> = candidates
            .into_iter()
            .enumerate()
            .map(|(i, c)| {
                let k_s = if request.mode == FindMode::Vector {
                    0.0
                } else {
                    kw_norm[i]
                };
                let v_s = if request.mode == FindMode::Keyword {
                    0.0
                } else {
                    vec_norm[i]
                };
                let fused = match request.mode {
                    FindMode::Keyword => k_s,
                    FindMode::Vector => v_s,
                    FindMode::Hybrid => cfg.keyword_weight * k_s + cfg.vector_weight * v_s,
                };
                let mtime_ns = c.mtime_ns;
                let filename_tier = c.filename_tier;
                let filename_overlap = c.filename_overlap;
                let _ = c.chunk_id;
                (
                    HybridHit {
                        library: c.library,
                        scope: c.scope,
                        path: c.path,
                        line_start: c.line_start,
                        line_end: c.line_end,
                        heading_path: c.heading_path,
                        score: fused,
                        keyword_score: k_s,
                        vector_score: v_s,
                        similarity: c.raw_vec.map(|cos| (cos * 1000.0).round() / 1000.0),
                        snippet: c.snippet,
                    },
                    mtime_ns,
                    filename_tier,
                    filename_overlap,
                )
            })
            .collect();

        // A filename-like query orders by exact full-name tier, then
        // exact stem tier, then the fused score. Every other query
        // orders by the fused score only; file-name token overlap is a
        // tie-breaker after the score, then newer file time wins. The
        // same keys apply to keyword, vector and hybrid scores.
        let filename_like = crate::keyword::query_has_filename_shape(query)
            || scored.iter().any(|(_, _, tier, _)| *tier > 0);
        scored.sort_by(
            |(a, a_mtime, a_tier, a_overlap), (b, b_mtime, b_tier, b_overlap)| {
                let score_order = b
                    .score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal);
                let overlap_order = b_overlap
                    .partial_cmp(a_overlap)
                    .unwrap_or(std::cmp::Ordering::Equal);
                let base = if filename_like {
                    b_tier
                        .cmp(a_tier)
                        .then_with(|| score_order)
                        .then_with(|| overlap_order)
                } else {
                    score_order.then_with(|| overlap_order)
                };
                base.then_with(|| b_mtime.cmp(a_mtime))
                    .then_with(|| a.path.cmp(&b.path))
                    .then_with(|| a.line_start.cmp(&b.line_start))
                    .then_with(|| a.library.cmp(&b.library))
            },
        );

        // The same slide may be found through either the notes or body.
        // Identical PDF pages should not occupy every slot in a short list.
        let mut seen = std::collections::HashSet::new();
        scored.retain(|(h, _, _, _)| {
            let page =
                h.heading_path.starts_with("p.") && h.path.to_ascii_lowercase().ends_with(".pdf");
            if !page && !h.heading_path.starts_with("Slide ") {
                return true;
            }
            let location = if page { "" } else { &h.heading_path };
            !h.snippet.is_empty()
                && seen.insert((
                    h.library.clone(),
                    h.path.clone(),
                    location.to_owned(),
                    h.snippet.clone(),
                ))
        });
        let total_candidates = scored.len();
        scored.truncate(k);
        let mut kept = Vec::with_capacity(scored.len());
        let mut used_bytes = 0usize;
        let mut budget_dropped = 0usize;
        for (mut hit, _mtime_ns, _tier, _overlap) in scored {
            let (excerpt, skipped) = terms.excerpt(&hit.snippet, request.byte_budget);
            hit.line_start = hit.line_start.saturating_add(skipped).min(hit.line_end);
            hit.line_end = hit.line_end.min(
                hit.line_start
                    .saturating_add(excerpt.lines().count().saturating_sub(1) as i64),
            );
            hit.snippet = excerpt.into();
            let need = hit.snippet.len();
            if used_bytes.saturating_add(need) <= request.byte_budget {
                used_bytes += need;
                kept.push(hit);
            } else {
                budget_dropped += 1;
            }
        }
        let truncated = total_candidates.saturating_sub(k) + budget_dropped;

        // Vector mode never ranked by keywords, so it never claims
        // keyword-only ranking. Notices are per library: the global
        // line appears only when every searched library is
        // keyword-only; a mixed search names only those libraries.
        let keyword_only_libs: Vec<&str> = lib_reports
            .iter()
            .filter(|l| l.vector != "ok")
            .map(|l| l.id.as_str())
            .collect();
        let notice = if request.mode == FindMode::Keyword {
            Some(crate::embed::keyword_mode_notice())
        } else if request.mode == FindMode::Hybrid && !keyword_only_libs.is_empty() {
            if keyword_only_libs.len() == lib_reports.len() {
                Some(crate::embed::keyword_only_notice())
            } else {
                Some(crate::embed::mixed_keyword_only_notice(&keyword_only_libs))
            }
        } else {
            None
        };

        let mut cut = Vec::new();
        if no_match {
            cut.push(
                "No close match. Search the files directly. / 找不到相符的段落，請直接搜尋檔案。"
                    .to_owned(),
            );
        }
        if budget_dropped > 0 {
            cut.push(format!(
                "INCOMPLETE: {budget_dropped} results left out by the size limit: raise --byte-budget or narrow the query / 結果未完整：大小上限略過 {budget_dropped} 筆，請提高 --byte-budget 或縮小查詢"
            ));
        }
        if !unindexed.is_empty() {
            let names = unindexed.join(", ");
            cut.push(format!(
                "INCOMPLETE: not indexed, so not searched: {names}: run `wefton library index <id>` / 結果未完整：{names} 尚未建立索引而未搜尋，請執行 `wefton library index <id>`"
            ));
        }
        let notice = if cut.is_empty() {
            notice
        } else {
            if no_match
                && !keyword_only_libs.is_empty()
                && keyword_only_libs.len() == lib_reports.len()
            {
                cut.push("Keyword-only search. / 僅使用關鍵字搜尋。".to_owned());
            } else {
                cut.extend(notice);
            }
            Some(cut.join(" "))
        };

        Ok(HybridFindResult {
            query: query.to_owned(),
            mode: request.mode,
            keyword_weight: cfg.keyword_weight,
            vector_weight: cfg.vector_weight,
            libraries: lib_reports,
            hits: kept,
            truncated,
            ms: start.elapsed().as_millis(),
            notice,
        })
    }
}
