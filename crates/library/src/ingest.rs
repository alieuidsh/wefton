mod office;
mod office_md;
#[cfg(feature = "pdf")]
mod pdf;
pub mod pdf_detect;
use crate::keyword::KeywordBackend;
use crate::skips::SkipCounts;
use crate::{Registry, chunk, error, field, io, now, text};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};
use wefton_code_index::exclusions::{ExclusionConfig, ExclusionEngine};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::StorePort;

fn db_error(e: impl std::fmt::Display) -> WeftonError {
    error(ErrorCode::IoError, e.to_string())
}
fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
// The walker's entry can go stale. Check the handle used for every format
// before reading any bytes, including in the PDF worker.
fn open_document(
    protection: &ExclusionEngine,
    root: &Path,
    path: &str,
) -> Result<(fs::File, fs::Metadata), &'static str> {
    let file = crate::wiki::paths::open_read(root, path).map_err(|_| "unreadable")?;
    if !protection.may_leave_disk(root, path, &file) {
        return Err(crate::skips::RED_LISTED);
    }
    let meta = file.metadata().map_err(|_| "unreadable")?;
    Ok((file, meta))
}

fn read_document(
    protection: &ExclusionEngine,
    root: &Path,
    path: &str,
) -> Result<(fs::Metadata, Vec<u8>, String), &'static str> {
    use std::io::Read as _;
    let (file, meta) = open_document(protection, root, path)?;
    let mut bytes = Vec::new();
    file.take(meta.len())
        .read_to_end(&mut bytes)
        .map_err(|_| "unreadable")?;
    if bytes.len() as u64 != meta.len() {
        return Err("unreadable");
    }
    let digest = hash(&bytes);
    Ok((meta, bytes, digest))
}

fn patterns(patterns: &[String], ignore_case: bool) -> Result<GlobSet, WeftonError> {
    let mut b = GlobSetBuilder::new();
    for p in patterns {
        b.add(
            GlobBuilder::new(p)
                .case_insensitive(ignore_case)
                .build()
                .map_err(db_error)?,
        );
    }
    b.build().map_err(db_error)
}
fn strings(value: Option<&JsonValue>) -> Vec<String> {
    match value {
        Some(JsonValue::Array(a)) => a
            .iter()
            .filter_map(|v| match v {
                JsonValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}
fn yaml_value(y: &yaml_rust2::Yaml) -> Value {
    use yaml_rust2::Yaml;
    match y {
        Yaml::String(s) => json!(s),
        Yaml::Integer(n) => json!(n),
        Yaml::Real(s) => s.parse::<f64>().ok().map_or(Value::Null, |n| json!(n)),
        Yaml::Boolean(b) => json!(b),
        Yaml::Array(a) => a.iter().map(yaml_value).collect(),
        Yaml::Hash(h) => h
            .iter()
            .filter_map(|(k, v)| k.as_str().map(|s| (s.to_owned(), yaml_value(v))))
            .collect(),
        _ => Value::Null,
    }
}
fn front_matter(text: &str) -> (&str, usize, Value) {
    let mut lines = text.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return (text, 1, json!({}));
    };
    if first.trim() != "---" {
        return (text, 1, json!({}));
    }
    let mut length = first.len();
    let mut yaml = String::new();
    let mut count = 1;
    for line in lines {
        count += 1;
        length += line.len();
        if matches!(line.trim(), "---" | "...") {
            // Two thematic breaks can enclose ordinary Markdown prose.
            let Some(value) = yaml_rust2::YamlLoader::load_from_str(&yaml)
                .ok()
                .and_then(|v| v.first().map(yaml_value))
                .filter(Value::is_object)
            else {
                return (text, 1, json!({}));
            };
            return (&text[length..], count + 1, value);
        }
        yaml.push_str(line);
    }
    (text, 1, json!({}))
}
fn metadata(text: &str, front: &Value) -> String {
    let mut tags = Vec::new();
    let mut links = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '#'
            && (i == 0
                || text[..i]
                    .chars()
                    .next_back()
                    .is_none_or(|p| p.is_whitespace() || p == '('))
        {
            let tag: String = chars
                .clone()
                .map(|(_, c)| c)
                .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '/'))
                .collect();
            if !tag.is_empty() && !tags.contains(&tag) {
                tags.push(tag);
            }
        }
        if c == '['
            && text[i..].starts_with("[[")
            && let Some(end) = text[i + 2..].find("]]")
        {
            let target = text[i + 2..i + 2 + end]
                .split(['|', '#'])
                .next()
                .unwrap_or("")
                .trim()
                .to_owned();
            if !target.is_empty() && !links.contains(&target) {
                links.push(target);
            }
        }
    }
    json!({"tags":tags,"links":links,"front_matter":front}).to_string()
}
#[derive(Default)]
pub struct IndexResult {
    library: String,
    files_scanned: u64,
    files_changed: u64,
    files_deleted: u64,
    chunks_added: u64,
    chunks_kept: u64,
    chunks_deleted: u64,
    keyword_added: usize,
    keyword_removed: usize,
    vectors_embedded: usize,
    vectors_remaining: usize,
    embed: String,
    embed_error: Option<String>,
    embed_notice: Option<String>,
    embed_device: Option<String>,
    keyword_backend: String,
    ms: u128,
    skipped: Vec<Value>,
    skip_counts: SkipCounts,
}

/// The index pauses when memory is short: mark it and say the one
/// command that continues it. The pause overwrites a device notice;
/// the device notice returns on the next run.
fn apply_pause(result: &mut IndexResult, stats: &crate::embed::EmbedStats, id: &str) {
    if !stats.paused {
        result.embed = "ok".into();
        return;
    }
    result.embed = "paused".into();
    let retry = wefton_foundation::next_command::PrintedCommand::wefton(&["library", "index"])
        .arg(id)
        .to_string();
    result.embed_notice = Some(format!(
        "Indexing paused: memory is short, so the rest waits; run `{retry}` again later to continue. / 索引已暫停：記憶體不足，剩下的等一下再做；請稍後再執行 `{retry}` 繼續。"
    ));
}

impl IndexResult {
    pub fn json(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("library".into(), json!(self.library));
        obj.insert("files_scanned".into(), json!(self.files_scanned));
        obj.insert("files_changed".into(), json!(self.files_changed));
        obj.insert("files_deleted".into(), json!(self.files_deleted));
        obj.insert("chunks_added".into(), json!(self.chunks_added));
        obj.insert("chunks_kept".into(), json!(self.chunks_kept));
        obj.insert("chunks_deleted".into(), json!(self.chunks_deleted));
        obj.insert("keyword_added".into(), json!(self.keyword_added));
        obj.insert("keyword_removed".into(), json!(self.keyword_removed));
        obj.insert("vectors_embedded".into(), json!(self.vectors_embedded));
        obj.insert("vectors_remaining".into(), json!(self.vectors_remaining));
        obj.insert(
            "embed".into(),
            json!(if self.embed.is_empty() {
                "skipped"
            } else {
                &self.embed
            }),
        );
        if let Some(err) = &self.embed_error {
            obj.insert("embed_error".into(), json!(err));
        }
        if let Some(notice) = &self.embed_notice {
            obj.insert("embed_notice".into(), json!(notice));
        }
        if let Some(device) = &self.embed_device {
            obj.insert("embed_device".into(), json!(device));
        }
        // Plain keyword-only statement (one bilingual line) whenever this
        // index run left search without vector scores.
        let effective_embed = if self.embed.is_empty() {
            "skipped"
        } else {
            self.embed.as_str()
        };
        if effective_embed != "ok" {
            obj.insert("notice".into(), json!(crate::embed::keyword_only_notice()));
        }
        obj.insert(
            "keyword_backend".into(),
            json!(if self.keyword_backend.is_empty() {
                "fts5"
            } else {
                &self.keyword_backend
            }),
        );
        obj.insert("ms".into(), json!(self.ms));
        obj.insert("skip_counts".into(), self.skip_counts.json());
        obj.insert("skipped".into(), json!(self.skipped));
        Value::Object(obj)
    }
}

/// How long a second indexer waits for an active `index.lock` holder before
/// returning `Conflict`.
pub const INDEX_LOCK_WAIT: Duration = Duration::from_secs(2);

/// The schema part that marks a committed deletion whose physical
/// cleanup is not finished yet. Written in the deletion's own
/// transaction, removed only after every file is clean.
pub(crate) const PENDING_PURGE_PART: &str = "pending-purge:1";

/// Whether the pending-cleanup mark stands in this library folder.
pub(crate) fn pending_purge_marked(dir: &Path) -> Result<bool, WeftonError> {
    let Some(db) =
        wefton_storage::st_store::open_library_db_write(dir, Duration::from_secs(10), false)?
    else {
        return Ok(false);
    };
    let has_table: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='schema_parts')",
            [],
            |r| r.get(0),
        )
        .map_err(db_error)?;
    if !has_table {
        return Ok(false);
    }
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM schema_parts WHERE part=?1",
            params![PENDING_PURGE_PART],
            |r| r.get(0),
        )
        .map_err(db_error)?;
    Ok(count > 0)
}

fn clear_pending_purge(dir: &Path) -> Result<(), WeftonError> {
    let Some(db) =
        wefton_storage::st_store::open_library_db_write(dir, Duration::from_secs(10), false)?
    else {
        return Ok(());
    };
    db.execute(
        "DELETE FROM schema_parts WHERE part=?1",
        params![PENDING_PURGE_PART],
    )?;
    Ok(())
}

/// Held exclusive lock for indexing one library. Dropping it releases the OS lock.
pub struct IndexLock {
    library_id: String,
    _file: fs::File,
}

impl IndexLock {
    pub fn library_id(&self) -> &str {
        &self.library_id
    }
}

/// Acquire `dir/index.lock` for `id`, waiting up to `wait` before returning a
/// bilingual `Conflict` error naming the active holder (when readable).
pub fn acquire_index_lock(dir: &Path, id: &str, wait: Duration) -> Result<IndexLock, WeftonError> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut lock = options.open(dir.join("index.lock")).map_err(io)?;
    let deadline = Instant::now() + wait;
    loop {
        match lock.try_lock() {
            Ok(()) => {
                let _ = lock.set_len(0);
                let _ = lock.seek(SeekFrom::Start(0));
                let _ = write!(lock, "pid={}", std::process::id());
                let _ = lock.flush();
                return Ok(IndexLock {
                    library_id: id.to_owned(),
                    _file: lock,
                });
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                if Instant::now() >= deadline {
                    let mut buf = String::new();
                    let holder = lock
                        .seek(SeekFrom::Start(0))
                        .and_then(|_| Read::by_ref(&mut lock).take(128).read_to_string(&mut buf))
                        .ok()
                        .map(|_| buf.trim().to_owned())
                        .filter(|s| !s.is_empty());
                    let msg = match holder {
                        Some(who) => format!(
                            "library '{id}' is already being indexed ({who}); run indexing again after it finishes to include your files / 知識庫 '{id}' 正在建立索引（{who}）；完成後請再次執行索引，以處理你的檔案"
                        ),
                        None => format!(
                            "library '{id}' is already being indexed by another process; run indexing again after it finishes to include your files / 知識庫 '{id}' 正由另一個程序建立索引；完成後請再次執行索引，以處理你的檔案"
                        ),
                    };
                    return Err(error(ErrorCode::Conflict, msg));
                }
                let step = Duration::from_millis(25)
                    .min(deadline.saturating_duration_since(Instant::now()));
                std::thread::sleep(step);
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(io(e)),
        }
    }
}

/// The live keyword folder, the folder a rebuilt one is made in,
/// and the folder the old live one is renamed to for removal.
const TANTIVY_LIVE: &str = "tantivy";
const TANTIVY_BUILDING: &str = "tantivy.building";
const TANTIVY_OLD: &str = "tantivy.old";

/// Sync every file below `dir` and `dir` itself, so a rebuilt index
/// is on disk before it is switched in.
fn sync_dir_tree(dir: &Path) -> Result<(), WeftonError> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(path) = stack.pop() {
        let meta = fs::metadata(&path).map_err(io)?;
        if meta.is_dir() {
            for entry in fs::read_dir(&path).map_err(io)? {
                stack.push(entry.map_err(io)?.path());
            }
        }
        fs::File::open(&path)
            .and_then(|file| file.sync_all())
            .map_err(io)?;
    }
    Ok(())
}

/// Test-only pause inside a purge, at a named point: the kill test
/// sets the point and a child process waits here to be ended.
#[cfg(test)]
fn purge_pause(dir: &Path, point: &str) {
    if std::env::var("WEFTON_SAFELIB_PURGE_PAUSE_AT")
        .ok()
        .as_deref()
        == Some(point)
    {
        let _ = fs::write(dir.join(format!("purge-pause-{point}")), point);
        for _ in 0..1500 {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

#[cfg(not(test))]
fn purge_pause(_dir: &Path, _point: &str) {}

/// Remove one keyword folder, or a plain file standing in its place.
fn remove_keyword_path(path: &Path) -> Result<(), WeftonError> {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Ok(());
    };
    if meta.is_dir() && !meta.file_type().is_symlink() {
        fs::remove_dir_all(path).map_err(io)
    } else {
        fs::remove_file(path).map_err(io)
    }
}

/// Remove every keyword folder of a library, and prove none is left.
fn remove_tantivy_folders(dir: &Path) -> Result<(), WeftonError> {
    for name in [TANTIVY_LIVE, TANTIVY_BUILDING, TANTIVY_OLD] {
        let folder = dir.join(name);
        remove_keyword_path(&folder)?;
        if folder.exists() {
            return Err(db_error("keyword index folder could not be removed"));
        }
    }
    Ok(())
}

/// Purge by building a new keyword index, never by marking the old
/// one: build from what remains in the database, sync it, switch it
/// in by one rename, then remove the old folder. The database is
/// the source, so an end at any point leaves a state the next run
/// rebuilds the same way. Vectors keep no folder of their own: their
/// rows leave with their chunks in the database, and the vacuum in
/// `purge_library_db_files` drops their old bytes the same way.
fn replace_tantivy_index(
    dir: &Path,
    db: &wefton_storage::st_store::LibraryDb,
    tokenize: crate::keyword::Tokenize,
) -> Result<(), WeftonError> {
    let live = dir.join(TANTIVY_LIVE);
    let building = dir.join(TANTIVY_BUILDING);
    let old = dir.join(TANTIVY_OLD);
    // A stale old or building folder is never live: a former run
    // ended before it could be removed, and the database rebuilds.
    for stale in [&building, &old] {
        remove_keyword_path(stale)?;
    }
    crate::keyword::TantivyBackend::new(building.clone(), tokenize).sync(db)?;
    sync_dir_tree(&building)?;
    purge_pause(dir, "before-switch");
    if live.exists() {
        fs::rename(&live, &old).map_err(io)?;
    }
    fs::rename(&building, &live).map_err(io)?;
    fs::File::open(dir)
        .and_then(|file| file.sync_all())
        .map_err(io)?;
    purge_pause(dir, "after-switch");
    purge_pause(dir, "before-removal");
    remove_keyword_path(&old)?;
    if old.exists() || building.exists() {
        return Err(db_error("old keyword index folder could not be removed"));
    }
    Ok(())
}

impl Registry {
    /// Finish a pending physical cleanup, if the mark stands:
    /// rebuild or remove the keyword files, purge the database and
    /// its log, and only then, when no old folder is left, take the
    /// mark away. The caller holds the index lock (index) or has
    /// just taken it (find). Any failure keeps the mark, so the next
    /// open tries again.
    pub(crate) fn finish_pending_purge(
        &self,
        dir: &Path,
        keyword: Option<&dyn crate::keyword::KeywordBackend>,
    ) -> Result<(), WeftonError> {
        if !pending_purge_marked(dir)? {
            return Ok(());
        }
        let db =
            wefton_storage::st_store::open_library_db_write(dir, Duration::from_secs(10), false)?
                .ok_or_else(|| db_error("library database unavailable"))?;
        let total_chunks: i64 = db
            .query_row("SELECT count(*) FROM chunks", [], |r| r.get(0))
            .map_err(db_error)?;
        let find_cfg = crate::search::FindConfig::load(&self.data).unwrap_or_default();
        let use_tantivy = match find_cfg.keyword_backend {
            crate::search::KeywordBackendChoice::Tantivy => true,
            crate::search::KeywordBackendChoice::Fts5 => false,
            crate::search::KeywordBackendChoice::Auto => {
                (total_chunks.max(0) as usize) > crate::keyword::tantivy_auto_threshold()
            }
        };
        if use_tantivy {
            match keyword.and_then(|kw| kw.tokenize_fn()) {
                Some(tok) => replace_tantivy_index(dir, &db, tok)?,
                None => {
                    // This build has no keyword index: the old
                    // folder goes too, and its completeness part
                    // goes with it so a find does not trust it.
                    remove_tantivy_folders(dir)?;
                    db.execute(
                        "DELETE FROM schema_parts WHERE part=?1",
                        params![crate::keyword::TANTIVY_SCHEMA_PART],
                    )?;
                }
            }
        } else {
            remove_tantivy_folders(dir)?;
        }
        if let Some(kw) = keyword {
            kw.sync(&db)?;
        }
        drop(db);
        wefton_storage::st_store::purge_library_db_files(dir, Duration::from_secs(10))?;
        if dir.join(TANTIVY_OLD).exists() || dir.join(TANTIVY_BUILDING).exists() {
            return Err(db_error(
                "old keyword index folder is still present; pending purge kept",
            ));
        }
        clear_pending_purge(dir)
    }

    pub fn lock_index(&self, id: &str) -> Result<IndexLock, WeftonError> {
        if !crate::valid_id(id) {
            return Err(error(ErrorCode::InvalidInput, "invalid library id"));
        }
        self.store
            .get("libraries", id)?
            .ok_or_else(|| error(ErrorCode::NotFound, "library not found"))?;
        acquire_index_lock(&self.data.join("libraries").join(id), id, INDEX_LOCK_WAIT)
    }

    pub fn index(&self, id: &str) -> Result<IndexResult, WeftonError> {
        self.index_with_options(id, None, None, true, None, || {})
    }

    pub fn index_with_backends(
        &self,
        id: &str,
        keyword: Option<&dyn crate::keyword::KeywordBackend>,
        embedder: Option<&dyn crate::embed::Embedder>,
        no_embed: bool,
    ) -> Result<IndexResult, WeftonError> {
        self.index_with_options(id, keyword, embedder, no_embed, None, || {})
    }

    pub fn index_with_backends_locked(
        &self,
        id: &str,
        lock: &IndexLock,
        keyword: Option<&dyn crate::keyword::KeywordBackend>,
        embedder: Option<&dyn crate::embed::Embedder>,
        no_embed: bool,
    ) -> Result<IndexResult, WeftonError> {
        if lock.library_id() != id {
            return Err(error(
                ErrorCode::InvalidInput,
                "index lock does not match library id",
            ));
        }
        self.index_with_options(id, keyword, embedder, no_embed, Some(lock), || {})
    }

    #[cfg(test)]
    fn index_with_before_commit(
        &self,
        id: &str,
        before_commit: impl FnOnce(),
    ) -> Result<IndexResult, WeftonError> {
        self.index_with_options(id, None, None, true, None, before_commit)
    }

    fn index_with_options(
        &self,
        id: &str,
        keyword: Option<&dyn crate::keyword::KeywordBackend>,
        embedder: Option<&dyn crate::embed::Embedder>,
        no_embed: bool,
        held_lock: Option<&IndexLock>,
        before_commit: impl FnOnce(),
    ) -> Result<IndexResult, WeftonError> {
        if !crate::valid_id(id) {
            return Err(error(ErrorCode::InvalidInput, "invalid library id"));
        }
        // The person's red list and secret file names hold for the
        // library exactly as for the code index and the sandbox: the
        // same compiled object decides, before any file is opened. An
        // unreadable list fails the run closed, never open.
        let protection = Arc::new(ExclusionEngine::compile(&ExclusionConfig {
            data_dir: Some(self.data.clone()),
            ..Default::default()
        })?);
        let record = self
            .store
            .get("libraries", id)?
            .ok_or_else(|| error(ErrorCode::NotFound, "library not found"))?;
        let root = Path::new(
            field(&record, "root")
                .ok_or_else(|| error(ErrorCode::InvalidInput, "missing library root"))?,
        );
        let dir = self.data.join("libraries").join(id);
        let _owned_lock = if held_lock.is_none() {
            Some(acquire_index_lock(&dir, id, INDEX_LOCK_WAIT)?)
        } else {
            None
        };
        // A cleanup left pending by an index that ended at any
        // moment is finished before this run walks: the mark is
        // looked at first, every time.
        self.finish_pending_purge(&dir, keyword)?;
        let start = Instant::now();
        let mut includes = strings(record.fields.get("include"));
        let default_includes = includes.is_empty();
        if default_includes {
            includes = vec![
                "**/*.md".into(),
                "**/*.markdown".into(),
                "**/*.txt".into(),
                "**/*.pdf".into(),
                "**/*.docx".into(),
                "**/*.doc".into(),
                "**/*.xlsx".into(),
                "**/*.xls".into(),
                "**/*.pptx".into(),
                "**/*.ppt".into(),
                "**/*.odt".into(),
                "**/*.ods".into(),
                "**/*.odp".into(),
                "**/*.png".into(),
                "**/*.jpg".into(),
                "**/*.jpeg".into(),
                "**/*.wav".into(),
                "**/*.mp4".into(),
                "**/*.mkv".into(),
                "**/*.webm".into(),
            ];
        }
        let includes = patterns(&includes, default_includes)?;
        let excludes = patterns(&strings(record.fields.get("exclude")), false)?;
        let db = wefton_storage::st_store::open_library_db_write(
            &dir,
            std::time::Duration::from_secs(10),
            true,
        )?
        .ok_or_else(|| db_error("library database unavailable"))?;
        let tx = db.transaction()?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS schema_parts(part TEXT PRIMARY KEY); INSERT OR IGNORE INTO schema_parts VALUES('ingest:1'); CREATE TABLE IF NOT EXISTS files(path TEXT PRIMARY KEY, content_hash TEXT NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL); CREATE TABLE IF NOT EXISTS chunks(id INTEGER PRIMARY KEY, path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE, ord INTEGER NOT NULL, heading_path TEXT NOT NULL, line_start INTEGER NOT NULL, line_end INTEGER NOT NULL, content_hash TEXT NOT NULL, text TEXT NOT NULL, meta TEXT NOT NULL DEFAULT '{}', UNIQUE(path, ord));").map_err(db_error)?;
        let tokenize = keyword.and_then(|kw| kw.tokenize_fn());
        let mut chunks_changed = false;
        let mut result = IndexResult {
            library: id.into(),
            ..Default::default()
        };
        let mut seen = HashSet::new();
        // Hidden files stay out, as the code map does: a `.env` in a
        // folder given to the library must never become searchable.
        let walker = ignore::WalkBuilder::new(root)
            .hidden(true)
            .require_git(false)
            .build();
        fn walk_error_path(err: &ignore::Error) -> Option<&Path> {
            match err {
                ignore::Error::WithPath { path, .. } => Some(path),
                ignore::Error::WithLineNumber { err, .. }
                | ignore::Error::WithDepth { err, .. } => walk_error_path(err),
                ignore::Error::Partial(errors) => errors.iter().find_map(walk_error_path),
                _ => None,
            }
        }
        'files: for entry in walker {
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) => {
                    // Name the folder that is gone: the walker's path,
                    // relative to the root when it is below it, else the root.
                    let at = walk_error_path(&err).unwrap_or(root);
                    let relative = at
                        .strip_prefix(root)
                        .ok()
                        .filter(|rel| !rel.as_os_str().is_empty())
                        .map(|rel| rel.to_string_lossy().replace('\\', "/"));
                    // A walk error must not reveal a protected name without
                    // --show-skipped. There is no file to open on this path.
                    let reason = protection
                        .classify_protected(root, relative.as_deref().unwrap_or_default())
                        .map_or_else(|| format!("read error: {err}"), |r| r.as_str().to_owned());
                    let path = relative.unwrap_or_else(|| root.to_string_lossy().into_owned());
                    result.skipped.push(json!({"path":path,"reason":reason}));
                    continue;
                }
            };
            let relative = entry.path().strip_prefix(root).map_err(db_error)?;
            let Some(path) = relative.to_str().map(|s| s.replace('\\', "/")) else {
                continue;
            };
            // A link is never followed out of the root: it is refused
            // and counted, whether it leads out or stays inside. This
            // count runs before the include filter, so a linked folder
            // is counted even when its name matches no pattern.
            if entry.path_is_symlink() {
                result.skip_counts.record(crate::skips::SYMLINK);
                result
                    .skipped
                    .push(json!({"path":path,"reason":crate::skips::SYMLINK}));
                continue;
            }
            if !includes.is_match(&path) || excludes.is_match(&path) {
                continue;
            }
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            // Red-listed and secret-named files are refused before they
            // are opened. They stay out of `seen`, so a file the library
            // already holds loses its rows below like a deleted file.
            if let Some(reason) = protection.classify_protected(root, &path) {
                let reason = reason.as_str();
                result.skip_counts.record(reason);
                result.skipped.push(json!({"path":path,"reason":reason}));
                continue;
            }
            result.files_scanned += 1;
            let is_pdf = path.to_ascii_lowercase().ends_with(".pdf");
            let office_format = office::Format::from_path(&path);
            let is_office = office_format.is_some();
            let media_kind = crate::media::MediaKind::from_path(&path);
            let is_media = media_kind.is_some();
            #[cfg(not(feature = "pdf"))]
            if is_pdf {
                seen.insert(path.clone());
                result
                    .skipped
                    .push(json!({"path":path,"reason":"pdf support disabled in this build"}));
                continue;
            }
            // A single unreadable document must not roll back its siblings.
            // Leave it out of seen so an old copy cannot stay searchable.
            macro_rules! read_or_skip {
                ($read:expr) => {
                    match $read {
                        Ok(value) => value,
                        Err(reason) => {
                            result.skipped.push(json!({"path":path,"reason":reason}));
                            continue 'files;
                        }
                    }
                };
            }
            let document_start = Instant::now();
            let (meta, bytes, digest) = if is_pdf {
                let pdf_root = root.to_owned();
                let pdf_rel = path.clone();
                let (sender, receiver) = std::sync::mpsc::sync_channel(1);
                let protection = Arc::clone(&protection);
                let worker = std::thread::Builder::new().spawn(move || {
                    let value = read_document(&protection, &pdf_root, &pdf_rel);
                    let _ = sender.send(value);
                });
                if let Err(err) = worker {
                    result
                        .skipped
                        .push(json!({"path":path,"reason":format!("read error: {err}")}));
                    continue;
                }
                let remaining = self.pdf_timeout.saturating_sub(document_start.elapsed());
                match receiver.recv_timeout(remaining) {
                    Ok(value) => read_or_skip!(value),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        result
                            .skipped
                            .push(json!({"path":path,"reason":"timeout:page>=1"}));
                        continue;
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        result
                            .skipped
                            .push(json!({"path":path,"reason":"read worker panic"}));
                        continue;
                    }
                }
            } else if is_office {
                let deadline = document_start + self.pdf_timeout;
                let (file, meta) = read_or_skip!(open_document(&protection, root, &path));
                match office::read_bounded_file(file, deadline) {
                    Ok(bytes) => {
                        let digest = hash(&bytes);
                        (meta, bytes, digest)
                    }
                    Err(code) => {
                        let (en, zh) = office::reason_messages(code);
                        result.skipped.push(
                            json!({"path":path,"reason":code,"reason_en":en,"reason_zh_tw":zh}),
                        );
                        continue;
                    }
                }
            } else if is_media {
                // Stream-hash media files: a multi-GB video or WAV must never
                // be read whole into memory just to compute its digest and a
                // stem chunk. Media chunks are built from the path stem, so
                // no bytes are retained here.
                let (file, meta) = read_or_skip!(open_document(&protection, root, &path));
                let digest = {
                    use std::io::Read as _;
                    let mut file = file.take(meta.len());
                    let mut hasher = Sha256::new();
                    let mut buf = [0u8; 64 * 1024];
                    while file.limit() > 0 {
                        let n = file.limit().min(buf.len() as u64) as usize;
                        read_or_skip!(file.read_exact(&mut buf[..n]).map_err(|_| "unreadable"));
                        hasher.update(&buf[..n]);
                    }
                    hasher
                        .finalize()
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect()
                };
                (meta, Vec::new(), digest)
            } else {
                read_or_skip!(read_document(&protection, root, &path))
            };
            let size = i64::try_from(meta.len()).map_err(db_error)?;
            let mtime: i64 = meta
                .modified()
                .map_err(io)?
                .duration_since(UNIX_EPOCH)
                .map_err(db_error)?
                .as_nanos()
                .try_into()
                .map_err(db_error)?;
            if !is_pdf && !is_office && !is_media && std::str::from_utf8(&bytes).is_err() {
                result
                    .skipped
                    .push(json!({"path":path,"reason":"invalid UTF-8"}));
                continue;
            }
            let previous: Option<(String, i64, i64)> = tx
                .query_row(
                    "SELECT content_hash,size,mtime_ns FROM files WHERE path=?1",
                    [&path],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(db_error)?;
            if previous
                .as_ref()
                .is_some_and(|(h, s, m)| *h == digest && *s == size && *m == mtime)
            {
                seen.insert(path);
                continue;
            }
            let office_extracted = if let Some(format) = office_format {
                let deadline = document_start + self.pdf_timeout;
                match office::extract_with_outcome(&bytes, format, deadline) {
                    Ok(outcome) => {
                        if let Some(cap) = outcome.cap_reason {
                            let (en, zh) = office::reason_messages(cap);
                            result.skipped.push(
                                json!({"path":path,"reason":cap,"reason_en":en,"reason_zh_tw":zh}),
                            );
                        }
                        Some((format, outcome.sections))
                    }
                    Err(code) => {
                        // Preserve the last good version for a corrupt Office
                        // archive, but never for a failed read or a timeout.
                        if code == office::CODE_CORRUPT {
                            seen.insert(path.clone());
                        }
                        let (en, zh) = office::reason_messages(code);
                        result.skipped.push(
                            json!({"path":path,"reason":code,"reason_en":en,"reason_zh_tw":zh}),
                        );
                        continue;
                    }
                }
            } else {
                None
            };
            seen.insert(path.clone());
            result.files_changed += 1;
            tx.execute("INSERT INTO files(path,content_hash,size,mtime_ns) VALUES(?1,?2,?3,?4) ON CONFLICT(path) DO UPDATE SET content_hash=excluded.content_hash,size=excluded.size,mtime_ns=excluded.mtime_ns", params![path,digest,size,mtime]).map_err(db_error)?;
            let mut old: HashMap<String, Vec<i64>> = HashMap::new();
            {
                let mut stmt = tx
                    .prepare("SELECT id,content_hash FROM chunks WHERE path=?1 ORDER BY ord DESC")
                    .map_err(db_error)?;
                let rows = stmt
                    .query_map([&path], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                    })
                    .map_err(db_error)?;
                for row in rows {
                    let (id, h) = row.map_err(db_error)?;
                    old.entry(h).or_default().push(id);
                }
            }
            tx.execute("UPDATE chunks SET ord=-ord-1 WHERE path=?1", [&path])
                .map_err(db_error)?;
            let mut items: Vec<(chunk::Chunk, String, String)> = Vec::new();
            if is_pdf {
                #[cfg(feature = "pdf")]
                {
                    let remaining = self.pdf_timeout.saturating_sub(document_start.elapsed());
                    let parsed = pdf::extract(bytes, remaining);
                    for reason in parsed.skipped {
                        result.skipped.push(json!({"path":path,"reason":reason}));
                    }
                    if !parsed.complete {
                        tx.execute("UPDATE files SET content_hash='' WHERE path=?1", [&path])
                            .map_err(db_error)?;
                    }
                    for page in parsed.pages {
                        let mut chunks = chunk::split(&page.text, true, 1);
                        if chunks.is_empty() {
                            chunks.push(chunk::Chunk {
                                heading_path: String::new(),
                                line_start: 1,
                                line_end: 1,
                                text: String::new(),
                            });
                        }
                        for mut c in chunks {
                            c.heading_path = if c.heading_path.is_empty() {
                                format!("p.{}", page.number)
                            } else {
                                format!("p.{} > {}", page.number, c.heading_path)
                            };
                            let meta = if let Some(reason) = page.tier2_reason {
                                json!({
                                    "page": page.number,
                                    "needs_tier2": true,
                                    "tier2_reason": reason.as_str(),
                                })
                            } else if c.text.trim().is_empty() {
                                json!({
                                    "page": page.number,
                                    "needs_tier2": true,
                                    "tier2_reason": "scan",
                                })
                            } else {
                                json!({"page": page.number})
                            };
                            let h = hash(format!("{}:{}", page.number, c.text).as_bytes());
                            items.push((c, h, meta.to_string()));
                        }
                    }
                }
                #[cfg(not(feature = "pdf"))]
                {
                    let _ = bytes;
                }
            } else if let Some((format, sections)) = office_extracted {
                for section in sections {
                    let mut chunks = chunk::split(&section.text, true, 1);
                    if chunks.is_empty() {
                        chunks.push(chunk::Chunk {
                            heading_path: section.heading.clone(),
                            line_start: 1,
                            line_end: 1,
                            text: String::new(),
                        });
                    }
                    for mut c in chunks {
                        if c.heading_path.is_empty() && !section.heading.is_empty() {
                            c.heading_path = section.heading.clone();
                        }
                        let meta = json!({"format":format.label(),"section":section.heading});
                        let h = hash(format!("{}:{}", section.heading, c.text).as_bytes());
                        items.push((c, h, meta.to_string()));
                    }
                }
            } else if let Some(kind) = media_kind {
                let stem = Path::new(&path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&path)
                    .to_owned();
                match kind {
                    crate::media::MediaKind::Image => {
                        let meta = json!({"kind": "image"}).to_string();
                        let h = hash(format!("media:image:{digest}").as_bytes());
                        items.push((
                            chunk::Chunk {
                                heading_path: stem.clone(),
                                line_start: 1,
                                line_end: 1,
                                text: stem,
                            },
                            h,
                            meta,
                        ));
                    }
                    crate::media::MediaKind::Audio => {
                        let meta = json!({"kind": "audio"}).to_string();
                        let h = hash(format!("media:audio:{digest}").as_bytes());
                        items.push((
                            chunk::Chunk {
                                heading_path: stem.clone(),
                                line_start: 1,
                                line_end: 1,
                                text: stem,
                            },
                            h,
                            meta,
                        ));
                    }
                    crate::media::MediaKind::Video => {
                        for t_s in crate::media::video_sample_timestamps_secs(None) {
                            let label = format!("{stem} t={t_s}s");
                            let meta = json!({"kind": "video_frame", "t_s": t_s}).to_string();
                            let h = hash(format!("media:video:{digest}:{t_s}").as_bytes());
                            items.push((
                                chunk::Chunk {
                                    heading_path: label.clone(),
                                    line_start: 1,
                                    line_end: 1,
                                    text: label,
                                },
                                h,
                                meta,
                            ));
                        }
                    }
                }
            } else {
                let markdown = !path.to_ascii_lowercase().ends_with(".txt");
                let body = std::str::from_utf8(&bytes).map_err(db_error)?;
                // A UTF-8 byte-order mark is an encoding signature, not text.
                let body = body.strip_prefix('\u{feff}').unwrap_or(body);
                let (body, first, front) = if markdown {
                    front_matter(body)
                } else {
                    (body, 1, json!({}))
                };
                for c in chunk::split(body, markdown, first) {
                    let h = hash(c.text.as_bytes());
                    let meta = metadata(&c.text, &front);
                    items.push((c, h, meta));
                }
            }
            for (ord, (mut c, h, meta)) in items.into_iter().enumerate() {
                let held = wefton_foundation::redact::held_value_registry();
                c.text = wefton_foundation::redact::scrub_secrets(&c.text, &held);
                c.heading_path = wefton_foundation::redact::scrub_secrets(&c.heading_path, &held);
                let meta = wefton_foundation::redact::scrub_secrets(&meta, &held);
                if let Some(id) = old.get_mut(&h).and_then(Vec::pop) {
                    tx.execute("UPDATE chunks SET ord=?1,heading_path=?2,line_start=?3,line_end=?4,meta=?5,text=?6 WHERE id=?7", params![ord as i64,c.heading_path,c.line_start as i64,c.line_end as i64,meta,c.text,id]).map_err(db_error)?;
                    result.chunks_kept += 1;
                } else {
                    tx.execute("INSERT INTO chunks(path,ord,heading_path,line_start,line_end,content_hash,text,meta) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)", params![path,ord as i64,c.heading_path,c.line_start as i64,c.line_end as i64,h,c.text,meta]).map_err(db_error)?;
                    result.chunks_added += 1;
                }
            }
            let mut deleted_ids = Vec::new();
            for ids in old.values() {
                for id in ids {
                    tx.execute("DELETE FROM chunks WHERE id=?1", [id])
                        .map_err(db_error)?;
                    deleted_ids.push(*id);
                    result.chunks_deleted += 1;
                }
            }
            // The keyword rows land in the same transaction as the chunks:
            // a stop after the commit can never leave an indexed file
            // unfindable.
            if let Some(tok) = tokenize {
                let sync = crate::keyword::sync_file_in_tx(&tx, &path, &deleted_ids, tok)
                    .map_err(db_error)?;
                result.keyword_added += sync.added;
                result.keyword_removed += sync.removed;
            }
            chunks_changed = true;
        }
        let mut missing = Vec::new();
        {
            let mut stmt = tx.prepare("SELECT path FROM files").map_err(db_error)?;
            for row in stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(db_error)?
            {
                let path = row.map_err(db_error)?;
                if !seen.contains(&path) {
                    missing.push(path);
                }
            }
        }
        let purged_any = !missing.is_empty();
        if !missing.is_empty() {
            // The chunks of a deleted file leave their FTS rows behind
            // unless they go in the same transaction; the rows vanish with
            // the CASCADE below, so their FTS rows go first.
            let fts_exists: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='chunks_fts')",
                    [],
                    |r| r.get(0),
                )
                .map_err(db_error)?;
            if fts_exists {
                for path in &missing {
                    let removed: usize = tx
                        .execute(
                            "DELETE FROM chunks_fts WHERE rowid IN (SELECT id FROM chunks WHERE path=?1)",
                            [&path],
                        )
                        .map_err(db_error)?;
                    result.keyword_removed += removed;
                }
            }
        }
        for path in missing {
            let count: i64 = tx
                .query_row("SELECT count(*) FROM chunks WHERE path=?1", [&path], |r| {
                    r.get(0)
                })
                .map_err(db_error)?;
            tx.execute("DELETE FROM files WHERE path=?1", [&path])
                .map_err(db_error)?;
            result.files_deleted += 1;
            result.chunks_deleted += count as u64;
            chunks_changed = true;
        }
        let purged_any = purged_any || result.chunks_deleted > 0;
        // Maintain Tier-2 rows inside the Tier-0 transaction so deletion
        // cleanup, mtime restore and single-page carry-over are atomic with
        // the chunk changes that triggered them.
        let tier0 = crate::tier2::reconcile_tier0_tx(&tx, tokenize)?;
        chunks_changed |= tier0.chunks_mutated;
        if chunks_changed && tokenize.is_some() {
            // FTS5-only edits leave any Tantivy index and its completeness
            // marker pointing at the old chunk set. Dropping the marker in
            // the same transaction keeps a stop after the commit from
            // serving stale Tantivy rows: find reports the index as
            // unbuilt until the next write rebuilds it.
            tx.execute(
                "DELETE FROM schema_parts WHERE part=?1",
                params![crate::keyword::TANTIVY_SCHEMA_PART],
            )
            .map_err(db_error)?;
        }
        if purged_any {
            // The pending mark lands in the same commit as the
            // deletion. It is taken away only after the database, the
            // log and the keyword files are all clean, so an index
            // ended at any moment is finished by the next index or
            // find that opens this library.
            tx.execute(
                "INSERT OR IGNORE INTO schema_parts(part) VALUES(?1)",
                params![PENDING_PURGE_PART],
            )
            .map_err(db_error)?;
        }
        before_commit();
        tx.commit_schema()?;
        let total_chunks: i64 = db
            .query_row("SELECT count(*) FROM chunks", [], |r| r.get(0))
            .map_err(db_error)?;
        let find_cfg = crate::search::FindConfig::load(&self.data).unwrap_or_default();
        let use_tantivy = match find_cfg.keyword_backend {
            crate::search::KeywordBackendChoice::Tantivy => true,
            crate::search::KeywordBackendChoice::Fts5 => false,
            crate::search::KeywordBackendChoice::Auto => {
                (total_chunks.max(0) as usize) > crate::keyword::tantivy_auto_threshold()
            }
        };
        result.keyword_backend = "fts5".into();
        if !use_tantivy {
            // No stale keyword files stay behind when this library does
            // not serve Tantivy: their text is the library's text. A
            // failure keeps the pending mark for the next open.
            remove_tantivy_folders(&dir)?;
        }
        if let Some(kw) = keyword {
            // The keyword rows of this run are already committed with the
            // chunks; these syncs only repair gaps left by older runs.
            // A purge instead builds a new index and switches it in.
            if use_tantivy && let Some(tok) = kw.tokenize_fn() {
                if purged_any {
                    replace_tantivy_index(&dir, &db, tok)?;
                    result.keyword_backend = "tantivy".into();
                    let fts_repair = kw.sync(&db)?;
                    result.keyword_added += fts_repair.added;
                    result.keyword_removed += fts_repair.removed;
                } else {
                    let tantivy = crate::keyword::TantivyBackend::new(dir.join("tantivy"), tok);
                    let sync = tantivy.sync(&db)?;
                    let fts_repair = kw.sync(&db)?;
                    result.keyword_backend = "tantivy".into();
                    result.keyword_added += sync.added + fts_repair.added;
                    result.keyword_removed += sync.removed + fts_repair.removed;
                }
            } else {
                let sync = kw.sync(&db)?;
                result.keyword_added += sync.added;
                result.keyword_removed += sync.removed;
            }
        } else if purged_any && use_tantivy {
            // No keyword index in this build: the old folder goes too.
            remove_tantivy_folders(&dir)?;
            db.execute(
                "DELETE FROM schema_parts WHERE part=?1",
                params![crate::keyword::TANTIVY_SCHEMA_PART],
            )?;
        }
        if no_embed {
            let (existing_vectors, _) = crate::embed::library_vector_summary(&db)?;
            result.embed = "skipped".into();
            result.vectors_remaining =
                (total_chunks.max(0) as usize).saturating_sub(existing_vectors as usize);
        } else if embedder.is_none() && crate::parts::meaning(&self.data) == Some(false) {
            result.embed = "off".into();
            result.embed_notice = crate::parts::slow_trial_notice(&self.data);
        } else if let Some(emb) = embedder {
            match crate::embed::embed_missing_pausable(
                &db,
                emb,
                usize::MAX,
                &crate::embed::available_memory_mb,
            ) {
                Ok(stats) => {
                    apply_pause(&mut result, &stats, id);
                    result.vectors_embedded = stats.embedded;
                    result.vectors_remaining = stats.remaining;
                }
                Err(err) if wefton_foundation::core_error::is_schema_write_refusal(&err) => {
                    return Err(err);
                }
                Err(err) => {
                    let (existing_vectors, _) = crate::embed::library_vector_summary(&db)?;
                    result.embed = "unavailable".into();
                    result.embed_error = Some(err.message);
                    result.vectors_remaining =
                        (total_chunks.max(0) as usize).saturating_sub(existing_vectors as usize);
                }
            }
        } else {
            let (prod_emb, choice) = crate::embed::production_embedder(&self.data);
            result.embed_device = Some(choice.device.clone());
            result.embed_notice = choice.notice.clone();
            if prod_emb.is_none()
                && (choice.device == "off" || crate::parts::meaning(&self.data) == Some(false))
            {
                // The trial (or another process) switched meaning off:
                // words only, no retry, the notice says why.
                let (existing_vectors, _) = crate::embed::library_vector_summary(&db)?;
                result.embed = "unavailable".into();
                result.vectors_remaining =
                    (total_chunks.max(0) as usize).saturating_sub(existing_vectors as usize);
            } else {
                let load_res: Result<std::sync::Arc<dyn crate::embed::Embedder>, WeftonError> =
                    match prod_emb {
                        Some(e) => Ok(e),
                        None => crate::embed::OrtEmbedder::load_default(
                            &self.data,
                            crate::embed::DEFAULT_INTRA_THREADS,
                        )
                        .map(|e| {
                            std::sync::Arc::new(e) as std::sync::Arc<dyn crate::embed::Embedder>
                        }),
                    };
                match load_res.and_then(|ort_emb| {
                    crate::embed::embed_missing_pausable(
                        &db,
                        ort_emb.as_ref(),
                        usize::MAX,
                        &crate::embed::available_memory_mb,
                    )
                }) {
                    Ok(stats) => {
                        apply_pause(&mut result, &stats, id);
                        result.vectors_embedded = stats.embedded;
                        result.vectors_remaining = stats.remaining;
                    }
                    Err(err) if wefton_foundation::core_error::is_schema_write_refusal(&err) => {
                        return Err(err);
                    }
                    Err(err) => {
                        let (existing_vectors, _) = crate::embed::library_vector_summary(&db)?;
                        result.embed = "unavailable".into();
                        result.embed_error = Some(err.message);
                        result.vectors_remaining = (total_chunks.max(0) as usize)
                            .saturating_sub(existing_vectors as usize);
                    }
                }
            }
        }
        if purged_any {
            // A purged file's words must leave every file in the library
            // folder, not only the logical tables. The admitted handle
            // cannot vacuum, so storage does it on its own open once
            // this handle is closed. The mark is taken away only when
            // no old keyword folder is left.
            drop(db);
            wefton_storage::st_store::purge_library_db_files(
                &dir,
                std::time::Duration::from_secs(10),
            )?;
            if dir.join(TANTIVY_OLD).exists() || dir.join(TANTIVY_BUILDING).exists() {
                return Err(db_error(
                    "old keyword index folder is still present; pending purge kept",
                ));
            }
            clear_pending_purge(&dir)?;
        }
        // Every left-out file counts, whatever the reason. Recount from
        // the name list so no push site can forget its count.
        result.skip_counts = SkipCounts::default();
        for entry in &result.skipped {
            if let Some(reason) = entry.get("reason").and_then(Value::as_str) {
                result.skip_counts.record(reason);
            }
        }
        let skipped_entries: Vec<(String, String)> = result
            .skipped
            .iter()
            .filter_map(|entry| match (entry.get("path"), entry.get("reason")) {
                (Some(Value::String(path)), Some(Value::String(reason))) => {
                    Some((path.clone(), reason.clone()))
                }
                _ => None,
            })
            .collect();
        self.store.update("libraries", id, None, &mut |record| {
            record.fields.insert("status".into(), text("indexed"));
            record.fields.insert("last_indexed_at".into(), text(now()));
            record
                .fields
                .insert("skip_counts".into(), result.skip_counts.to_record());
            record.fields.insert(
                "skipped_paths".into(),
                crate::skips::entries_to_record(&skipped_entries),
            );
            Ok(Some(record.clone()))
        })?;
        result.ms = start.elapsed().as_millis();
        Ok(result)
    }
}

#[cfg(test)]
mod tests;
