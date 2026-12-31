use super::{
    KeywordBackend, KeywordHit, KeywordSync, TIE_GROUP_CAP, Tokenize, document_title_map,
    file_mtimes, filename_candidate_hits, make_snippet, rank_keyword_hits, row_tokens,
};
use rusqlite::{Connection, Error as SqlError, Result, params};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use tantivy::collector::TopDocs;
use tantivy::query::{BooleanQuery, Occur, Query, TermQuery};
use tantivy::schema::{
    FAST, Field, INDEXED, IndexRecordOption, STORED, Schema, TextFieldIndexing, TextOptions, Value,
};
use tantivy::tokenizer::WhitespaceTokenizer;
use tantivy::{Index, ReloadPolicy, TantivyDocument, Term};
use wefton_storage::st_store::LibraryTransaction;

pub const TANTIVY_SCHEMA_PART: &str = "keyword-tantivy:1";
pub const DEFAULT_TANTIVY_AUTO_THRESHOLD: usize = 200_000;
const WRITER_HEAP_BYTES: usize = 50_000_000;

static AUTO_THRESHOLD_OVERRIDE: AtomicUsize = AtomicUsize::new(0);

pub fn tantivy_auto_threshold() -> usize {
    let ov = AUTO_THRESHOLD_OVERRIDE.load(Ordering::Relaxed);
    if ov > 0 {
        ov
    } else {
        DEFAULT_TANTIVY_AUTO_THRESHOLD
    }
}

pub fn set_tantivy_auto_threshold_for_test(threshold: usize) {
    AUTO_THRESHOLD_OVERRIDE.store(threshold, Ordering::Relaxed);
}

pub fn clear_tantivy_auto_threshold_for_test() {
    AUTO_THRESHOLD_OVERRIDE.store(0, Ordering::Relaxed);
}

#[derive(Clone, Debug)]
pub struct TantivyBackend {
    dir: PathBuf,
    tokenize: Tokenize,
}

struct Fields {
    schema: Schema,
    chunk_id: Field,
    tokens: Field,
}

fn build_fields() -> Fields {
    let mut builder = Schema::builder();
    let chunk_id = builder.add_u64_field("chunk_id", FAST | STORED | INDEXED);
    let indexing = TextFieldIndexing::default()
        .set_tokenizer("whitespace")
        .set_index_option(IndexRecordOption::WithFreqs);
    let tokens = builder.add_text_field(
        "tokens",
        TextOptions::default().set_indexing_options(indexing),
    );
    Fields {
        schema: builder.build(),
        chunk_id,
        tokens,
    }
}

fn register_tokenizer(index: &Index) {
    index
        .tokenizers()
        .register("whitespace", WhitespaceTokenizer::default());
}

fn to_sql_err(msg: impl std::fmt::Display) -> SqlError {
    SqlError::ToSqlConversionFailure(Box::new(std::io::Error::other(msg.to_string())))
}

/// Deterministic FNV-1a 64 hash of the indexed token string. Stored in a
/// `tantivy_sync` sidecar table so same-id text edits are detected and
/// re-indexed instead of serving stale tokens forever.
fn token_hash(joined: &str) -> i64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in joined.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash as i64
}

fn ensure_sidecar_table(conn: &LibraryTransaction<'_>) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS tantivy_sync(\
         chunk_id INTEGER PRIMARY KEY, tok_hash INTEGER NOT NULL);",
    )
}

impl TantivyBackend {
    pub fn new(dir: impl Into<PathBuf>, tokenize: Tokenize) -> Self {
        Self {
            dir: dir.into(),
            tokenize,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn open_or_rebuild_index(&self, fields: &Fields) -> Result<(Index, bool)> {
        if self.dir.is_dir() {
            if let Ok(index) = Index::open_in_dir(&self.dir) {
                let s = index.schema();
                if s.get_field("chunk_id").is_ok()
                    && s.get_field("tokens").is_ok()
                    && Self::probe_segments(&index, fields).is_ok()
                {
                    register_tokenizer(&index);
                    return Ok((index, false));
                }
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
        std::fs::create_dir_all(&self.dir).map_err(to_sql_err)?;
        let index = Index::create_in_dir(&self.dir, fields.schema.clone()).map_err(to_sql_err)?;
        register_tokenizer(&index);
        Ok((index, true))
    }

    /// Open every segment's fast-field and inverted-index handles so a
    /// damaged segment file (for example a truncated `.idx`) is detected
    /// here and rebuilt from SQLite instead of failing the index run.
    fn probe_segments(index: &Index, fields: &Fields) -> Result<()> {
        let reader: tantivy::IndexReader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()
            .map_err(to_sql_err)?;
        reader.reload().map_err(to_sql_err)?;
        let searcher = reader.searcher();
        for segment_reader in searcher.segment_readers() {
            segment_reader
                .fast_fields()
                .u64("chunk_id")
                .map_err(to_sql_err)?;
            segment_reader
                .inverted_index(fields.tokens)
                .map_err(to_sql_err)?;
        }
        Ok(())
    }

    /// Cheap completeness probe for read-only find: live document count, or
    /// `None` when the directory is missing, unreadable, or corrupt.
    pub fn live_doc_count(&self) -> Result<Option<u64>> {
        let index = match Index::open_in_dir(&self.dir) {
            Ok(index) => index,
            Err(_) => return Ok(None),
        };
        register_tokenizer(&index);
        let reader: tantivy::IndexReader = match index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()
        {
            Ok(reader) => reader,
            Err(_) => return Ok(None),
        };
        let searcher = reader.searcher();
        if searcher.segment_readers().is_empty() && !self.dir.join("meta.json").is_file() {
            return Ok(None);
        }
        Ok(Some(searcher.num_docs()))
    }

    pub fn open_existing(&self) -> Result<Index> {
        let index = Index::open_in_dir(&self.dir).map_err(to_sql_err)?;
        register_tokenizer(&index);
        Ok(index)
    }

    fn indexed_chunk_ids(index: &Index, chunk_id_field: Field) -> Result<HashSet<u64>> {
        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()
            .map_err(to_sql_err)?;
        let searcher = reader.searcher();
        let mut ids = HashSet::new();
        for segment_reader in searcher.segment_readers() {
            let alive = segment_reader.alive_bitset();
            let fast = segment_reader
                .fast_fields()
                .u64("chunk_id")
                .map_err(to_sql_err)?;
            let _ = chunk_id_field;
            for doc_id in 0..segment_reader.max_doc() {
                if let Some(bits) = alive
                    && bits.is_deleted(doc_id)
                {
                    continue;
                }
                for val in fast.values_for_doc(doc_id) {
                    ids.insert(val);
                }
            }
        }
        Ok(ids)
    }
}

impl KeywordBackend for TantivyBackend {
    fn tokenize_fn(&self) -> Option<Tokenize> {
        Some(self.tokenize)
    }

    fn sync_tx(&self, conn: &LibraryTransaction<'_>) -> Result<KeywordSync> {
        let fields = build_fields();
        ensure_sidecar_table(conn)?;
        let (index, rebuilt) = self.open_or_rebuild_index(&fields)?;
        let existing = if rebuilt {
            HashSet::new()
        } else {
            Self::indexed_chunk_ids(&index, fields.chunk_id)?
        };
        if rebuilt {
            conn.execute("DELETE FROM tantivy_sync", [])?;
        }
        let sqlite_rows: Vec<(u64, String, String, String, i64)> = {
            let mut stmt = conn.prepare("SELECT id, text, heading_path, path, ord FROM chunks")?;
            stmt.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?.max(0) as u64,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            })?
            .collect::<Result<_>>()?
        };
        let title_rows: Vec<(String, i64, String)> = sqlite_rows
            .iter()
            .map(|(_, _, heading, path, ord)| (path.clone(), *ord, heading.clone()))
            .collect();
        let titles = document_title_map(&title_rows);
        let sqlite_ids: HashSet<u64> = sqlite_rows.iter().map(|(id, _, _, _, _)| *id).collect();
        let to_delete: Vec<u64> = existing
            .iter()
            .copied()
            .filter(|id| !sqlite_ids.contains(id))
            .collect();
        let to_add: Vec<&(u64, String, String, String, i64)> = sqlite_rows
            .iter()
            .filter(|(id, _, _, _, _)| !existing.contains(id))
            .collect();
        // Same-id edits: the chunk id survives in both the index and SQLite
        // but its indexed tokens are stale. Re-index every surviving id whose
        // token hash changed (or was never recorded) since the last sync.
        let sqlite_hashes: HashMap<u64, i64> = sqlite_rows
            .iter()
            .map(|(id, text, heading, path, _ord)| {
                let title = titles.get(path).map(String::as_str).unwrap_or("");
                (
                    *id,
                    token_hash(&row_tokens(text, heading, path, title, self.tokenize)),
                )
            })
            .collect();
        let stored_hashes: HashMap<u64, i64> = {
            let mut stmt = conn.prepare("SELECT chunk_id, tok_hash FROM tantivy_sync")?;
            stmt.query_map([], |row| {
                Ok((row.get::<_, i64>(0)?.max(0) as u64, row.get::<_, i64>(1)?))
            })?
            .collect::<Result<_>>()?
        };
        let to_refresh: Vec<u64> = sqlite_ids
            .iter()
            .copied()
            .filter(|id| {
                existing.contains(id)
                    && stored_hashes.get(id).copied() != sqlite_hashes.get(id).copied()
            })
            .collect();

        if !to_delete.is_empty() || !to_add.is_empty() || !to_refresh.is_empty() || rebuilt {
            let mut writer: tantivy::IndexWriter<TantivyDocument> =
                index.writer(WRITER_HEAP_BYTES).map_err(to_sql_err)?;
            for id in &to_delete {
                writer.delete_term(Term::from_field_u64(fields.chunk_id, *id));
            }
            conn.execute(
                "DELETE FROM tantivy_sync WHERE chunk_id NOT IN (SELECT id FROM chunks)",
                [],
            )?;
            for id in &to_refresh {
                writer.delete_term(Term::from_field_u64(fields.chunk_id, *id));
            }
            for (id, text, heading_path, path, _ord) in &to_add {
                let title = titles.get(path.as_str()).map(String::as_str).unwrap_or("");
                let joined = row_tokens(text, heading_path, path, title, self.tokenize);
                let mut doc = TantivyDocument::new();
                doc.add_u64(fields.chunk_id, *id);
                doc.add_text(fields.tokens, &joined);
                writer.add_document(doc).map_err(to_sql_err)?;
            }
            for id in &to_refresh {
                if to_add.iter().any(|(new_id, _, _, _, _)| new_id == id) {
                    continue;
                }
                if let Some((_, text, heading, path, _ord)) =
                    sqlite_rows.iter().find(|(sid, _, _, _, _)| sid == id)
                {
                    let title = titles.get(path).map(String::as_str).unwrap_or("");
                    let joined = row_tokens(text, heading, path, title, self.tokenize);
                    let mut doc = TantivyDocument::new();
                    doc.add_u64(fields.chunk_id, *id);
                    doc.add_text(fields.tokens, &joined);
                    writer.add_document(doc).map_err(to_sql_err)?;
                }
            }
            writer.commit().map_err(to_sql_err)?;
            writer.wait_merging_threads().map_err(to_sql_err)?;
            for (id, _, _, _, _) in &to_add {
                if let Some(hash) = sqlite_hashes.get(id) {
                    conn.execute(
                        "INSERT INTO tantivy_sync(chunk_id, tok_hash) VALUES (?1, ?2) \
                         ON CONFLICT(chunk_id) DO UPDATE SET tok_hash = excluded.tok_hash",
                        params![*id as i64, hash],
                    )?;
                }
            }
            for id in &to_refresh {
                if let Some(hash) = sqlite_hashes.get(id) {
                    conn.execute(
                        "INSERT INTO tantivy_sync(chunk_id, tok_hash) VALUES (?1, ?2) \
                         ON CONFLICT(chunk_id) DO UPDATE SET tok_hash = excluded.tok_hash",
                        params![*id as i64, hash],
                    )?;
                }
            }
        }

        conn.execute(
            "CREATE TABLE IF NOT EXISTS schema_parts(part TEXT PRIMARY KEY)",
            [],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO schema_parts(part) VALUES (?1)",
            params![TANTIVY_SCHEMA_PART],
        )?;
        Ok(KeywordSync {
            added: to_add.len() + to_refresh.len(),
            removed: to_delete.len(),
        })
    }

    fn search(&self, conn: &Connection, query: &str, limit: usize) -> Result<Vec<KeywordHit>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut distinct: Vec<String> = Vec::new();
        for token in (self.tokenize)(query) {
            if !distinct.contains(&token) {
                distinct.push(token);
            }
        }
        if distinct.is_empty() {
            return Ok(Vec::new());
        }
        let index = self.open_existing()?;
        let schema = index.schema();
        let chunk_id_field = schema.get_field("chunk_id").map_err(to_sql_err)?;
        let tokens_field = schema.get_field("tokens").map_err(to_sql_err)?;
        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()
            .map_err(to_sql_err)?;
        let searcher = reader.searcher();
        let clauses: Vec<(Occur, Box<dyn Query>)> = distinct
            .iter()
            .map(|tok| {
                let term = Term::from_field_text(tokens_field, tok);
                let q: Box<dyn Query> =
                    Box::new(TermQuery::new(term, IndexRecordOption::WithFreqs));
                (Occur::Should, q)
            })
            .collect();
        let bool_query = BooleanQuery::new(clauses);
        // Fetch the whole tie group at the cut (hard cap) so recency
        // can reorder tied scores before truncation.
        let fetch_limit = limit.max(TIE_GROUP_CAP);
        let top = searcher
            .search(
                &bool_query,
                &TopDocs::with_limit(fetch_limit).order_by_score(),
            )
            .map_err(to_sql_err)?;

        let mut stmt = conn.prepare(
            "SELECT path, heading_path, line_start, line_end, text FROM chunks WHERE id = ?1",
        )?;
        let mut hits = Vec::with_capacity(top.len());
        for (score, addr) in top {
            let doc: TantivyDocument = searcher.doc(addr).map_err(to_sql_err)?;
            let Some(cid) = doc.get_first(chunk_id_field).and_then(|v| v.as_u64()) else {
                continue;
            };
            let row: Option<(String, String, i64, i64, String)> = stmt
                .query_row(params![cid as i64], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                })
                .ok();
            if let Some((path, heading_path, line_start, line_end, text)) = row {
                hits.push(KeywordHit {
                    chunk_id: cid as i64,
                    score: f64::from(score),
                    snippet: make_snippet(&text, &distinct, self.tokenize),
                    path,
                    heading_path,
                    line_start,
                    line_end,
                });
            }
        }
        let known: HashSet<i64> = hits.iter().map(|h| h.chunk_id).collect();
        for cand in filename_candidate_hits(conn, query, &distinct, self.tokenize)? {
            if !known.contains(&cand.chunk_id) {
                hits.push(cand);
            }
        }
        let mtimes = file_mtimes(conn);
        let mut ranked = rank_keyword_hits(hits, query, &distinct, self.tokenize, &mtimes);
        ranked.truncate(limit);
        Ok(ranked)
    }
}
